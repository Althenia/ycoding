mod launcher {
    include!("support/launcher_service.rs");
    impl Runtime {
        pub fn stdout(&mut self) -> Vec<String> {
            assert!(self.child.try_wait().unwrap().is_some());
            if let Some(reader) = self.reader.take() {
                reader.join().unwrap();
            }
            self.lines.try_iter().collect()
        }
    }
}

use launcher::{Directory, Runtime, read, string};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    process::Command,
    time::Duration,
};
use ycoding_client::{Client, Endpoint, Location, Scope, from_json, to_json};
use ycoding_core::{
    ycoding_schema::{JsonObject, JsonValue, parse_json, stringify_json},
    ycoding_store::{Metadata, Options, Store, native, resources, session::Document},
};

const VERSION: &str = "native-failed-boot-test";
const PASSWORD: &str = "synthetic-service-password";
const FORMS_KEY: &str = "session/forms/clean-restart";
const CHECKPOINT: &str = r#"[{"title":"private-checkpoint-content"}]"#;
const STORE_ERROR: &str = "YCODING_DB: the target is not a regular file; nothing was changed";
const ASKS_FIRST: &str = "This file is left out, so every tool asks first and nothing is approved automatically until it is fixed";

enum BootFailure {
    Store,
    MissingConfigurationReference,
    UnownedForm,
    #[cfg(unix)]
    ConfigurationDirectory,
}

struct NativeService {
    runtime: Runtime,
    directory: Directory,
    info: JsonValue,
    url: String,
    startup_error: PathBuf,
}

impl NativeService {
    fn start(failure: BootFailure) -> Self {
        let directory = Directory::new();
        let available = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = available.local_addr().unwrap().port();
        drop(available);
        configure_service(&directory, port);
        let startup_error = directory.0.join("startup-error.txt");
        let mut command = command(&directory, &startup_error);
        match failure {
            BootFailure::Store => fail_store(&directory, &mut command),
            BootFailure::UnownedForm => unowned_form(&directory, &mut command),
            BootFailure::MissingConfigurationReference => {
                missing_reference(&directory, &mut command);
            }
            #[cfg(unix)]
            BootFailure::ConfigurationDirectory => {
                let source = directory.0.join("invalid-configuration");
                std::fs::create_dir(&source).unwrap();
                command.env("YCODING_CONFIG", source);
            }
        }
        let runtime = Runtime::spawn(command, &["serve", "--service"]);
        Self::registered(runtime, directory, port, startup_error)
    }

    fn registered(
        mut runtime: Runtime,
        directory: Directory,
        port: u16,
        startup_error: PathBuf,
    ) -> Self {
        let registration = directory.registration("local");
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let info = loop {
            match std::fs::metadata(&registration) {
                Ok(_) => break read(&registration),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    assert!(runtime.child.try_wait().unwrap().is_none());
                    assert!(
                        std::time::Instant::now() < deadline,
                        "native registration was not published"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("native registration could not be read: {error}"),
            }
        };
        let url = string(&info, "url");
        assert_eq!(url, format!("http://127.0.0.1:{port}"));
        assert_eq!(string(&info, "version"), VERSION);
        assert_eq!(string(&info, "password"), PASSWORD);
        assert_eq!(
            field(&info, "pid"),
            &JsonValue::Number(f64::from(runtime.child.id()))
        );
        assert!(!string(&info, "id").is_empty());
        Self {
            runtime,
            directory,
            info,
            url,
            startup_error,
        }
    }

    fn assert_status(&mut self, expected: u16) {
        for path in ["/health", "/api/health"] {
            let response = request(&self.url, path, Some(PASSWORD), None);
            self.assert_response(expected, response);
        }
    }

    fn assert_response(&mut self, expected: u16, response: (u16, String, String)) {
        let (status, body, headers) = response;
        assert!(self.runtime.child.try_wait().unwrap().is_none());
        assert_eq!(status, expected, "{body}");
        if expected == 503 {
            assert!(
                headers.lines().any(|line| {
                    line.split_once(':').is_some_and(|(name, value)| {
                        name.eq_ignore_ascii_case("retry-after") && value.trim() == "1"
                    })
                }),
                "{headers}"
            );
        }
        let health = parse_json(&body).unwrap();
        assert_eq!(field(&health, "healthy"), &JsonValue::Bool(true));
        assert_eq!(string(&health, "version"), VERSION);
        assert_eq!(field(&health, "pid"), field(&self.info, "pid"));
        assert_eq!(string(&health, "sourceEpoch"), string(&self.info, "id"));
        let error = TcpListener::bind(address(&self.url)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    }

    async fn wait_for_failed(&mut self) {
        ycoding_core::exec::timeout(Duration::from_secs(30), async {
            loop {
                let (status, body, headers) =
                    request(&self.url, "/api/health", Some(PASSWORD), None);
                match status {
                    500 => {
                        self.assert_response(500, (status, body, headers));
                        break;
                    }
                    503 => {
                        self.assert_response(503, (status, body, headers));
                        ycoding_core::exec::sleep(Duration::from_secs(1)).await;
                    }
                    _ => panic!("expected starting503 or failed500, received {status}: {body}"),
                }
            }
        })
        .await
        .expect("native service did not publish its genuine boot failure");
        self.assert_status(500);
    }

    async fn wait_for_healthy(&mut self) {
        assert!(self.runtime.ready().starts_with("server listening on "));
        ycoding_core::exec::timeout(Duration::from_secs(30), async {
            while request(&self.url, "/api/health", Some(PASSWORD), None).0 == 503 {
                ycoding_core::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("native service did not become healthy");
        self.assert_status(200);
        assert!(!self.startup_error.exists());
    }

    fn stop(&mut self) -> String {
        let body = format!(r#"{{"instanceID":"{}"}}"#, string(&self.info, "id"));
        let (status, body, _) =
            request(&self.url, "/api/service/stop", Some(PASSWORD), Some(&body));
        assert_eq!(status, 200);
        assert_eq!(
            field(&parse_json(&body).unwrap(), "accepted"),
            &JsonValue::Bool(true)
        );
        assert!(self.runtime.wait().success());
        self.wait_and_diagnostics()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.directory.0.join("data/ycoding/log/ycoding-local.log"))
            .unwrap()
    }

    async fn left_out_settings(&self) -> Vec<JsonValue> {
        let endpoint = Endpoint::registered(&self.directory.registration("local")).unwrap();
        let client = Client::connect(endpoint).await.unwrap();
        let location = Scope::Location(Location {
            directory: self.directory.0.to_str().unwrap().into(),
            workspace_id: None,
        });
        let result = client
            .call(
                "config.diagnostics",
                location,
                from_json(parse_json(r#"{"query":{}}"#).unwrap()),
            )
            .await
            .unwrap();
        let result = to_json(result).unwrap();
        let JsonValue::Array(items) = field(&result, "data") else {
            panic!("expected a diagnostics list");
        };
        items
            .iter()
            .filter(|item| string(item, "reason") == "invalid-json")
            .cloned()
            .collect()
    }

    fn wait_and_diagnostics(&mut self) -> String {
        let status = self.runtime.wait();
        assert!(status.code().is_some(), "{status}");
        assert_eq!(self.runtime.stdout(), Vec::<String>::new());
        let mut diagnostic = String::new();
        self.runtime
            .child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut diagnostic)
            .unwrap();
        diagnostic
    }
}

fn configure_service(directory: &Directory, port: u16) {
    let configuration = directory.0.join("config/ycoding/service-local.json");
    std::fs::create_dir_all(configuration.parent().unwrap()).unwrap();
    std::fs::write(
        configuration,
        format!(r#"{{"port":{port},"password":"{PASSWORD}"}}"#),
    )
    .unwrap();
}

fn fail_store(directory: &Directory, command: &mut Command) {
    let invalid = directory.0.join("invalid-store");
    std::fs::create_dir_all(&invalid).unwrap();
    command.env("YCODING_DB", invalid);
}

fn unowned_form(directory: &Directory, command: &mut Command) {
    let path = directory.0.join("form-checkpoint.redb");
    let store = Store::initialize(
        &path,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([9; 16], 1),
    )
    .unwrap();
    store
        .submit(|tx| {
            resources::set_kv(
                tx,
                &FORMS_KEY.into(),
                &Document::new(parse_json(CHECKPOINT).unwrap())?,
                1,
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();
    command.env("YCODING_DB", path);
}

fn missing_reference(directory: &Directory, command: &mut Command) {
    let mut configuration = JsonObject::new();
    configuration.insert(
        "model".into(),
        JsonValue::String(
            format!(
                "{{file:{}}}",
                directory.0.join("missing-model.txt").display()
            )
            .into(),
        ),
    );
    command.env(
        "YCODING_CONFIG_CONTENT",
        stringify_json(&JsonValue::Object(configuration)),
    );
}

fn command(directory: &Directory, startup_error: &std::path::Path) -> Command {
    let mut command = directory.command(VERSION, "local");
    command
        .current_dir(&directory.0)
        .env_remove("YCODING_DB")
        .env_remove("YCODING_DISABLE_CHANNEL_DB")
        .env("YCODING_SERVICE_STARTUP_ERROR_FILE", startup_error);
    command
}

fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    let JsonValue::Object(object) = value else {
        panic!("expected object");
    };
    object.get(&key.into()).unwrap()
}

fn address(url: &str) -> SocketAddr {
    url.strip_prefix("http://").unwrap().parse().unwrap()
}

fn request(
    url: &str,
    path: &str,
    password: Option<&str>,
    body: Option<&str>,
) -> (u16, String, String) {
    let address = address(url);
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(10)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let auth = password
        .map(|password| {
            format!(
                "Authorization: Basic {}\r\n",
                base64(format!("ycoding:{password}").as_bytes())
            )
        })
        .unwrap_or_default();
    let method = if body.is_some() { "POST" } else { "GET" };
    let body = body.unwrap_or("");
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: {address}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    (
        response.split_whitespace().nth(1).unwrap().parse().unwrap(),
        response.split_once("\r\n\r\n").unwrap().1.into(),
        response.split_once("\r\n\r\n").unwrap().0.into(),
    )
}

fn spawn_http_server(
    router: axum::Router,
) -> (
    SocketAddr,
    futures_channel::oneshot::Sender<()>,
    std::thread::JoinHandle<()>,
) {
    let std_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = std_listener.local_addr().unwrap();
    std_listener.set_nonblocking(true).unwrap();
    let (stop, stopped) = futures_channel::oneshot::channel::<()>();
    let handle = std::thread::spawn(move || {
        compio::runtime::Runtime::new()
            .unwrap()
            .block_on(async move {
                let listener = compio::net::TcpListener::from_std(std_listener).unwrap();
                cyper_axum::serve(listener, router)
                    .with_graceful_shutdown(async move {
                        let _ = stopped.await;
                    })
                    .await
                    .unwrap();
            });
    });
    (address, stop, handle)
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

async fn assert_port_released(url: &str) {
    let listener = compio::net::TcpListener::bind(address(url)).await.unwrap();
    assert_eq!(listener.local_addr().unwrap(), address(url));
}

#[compio::test]
async fn failed_store_boot_retains_native_owner_until_authenticated_exact_instance_stop() {
    let mut service = NativeService::start(BootFailure::Store);
    service.wait_for_failed().await;
    let registration = service.directory.registration("local");
    let original = std::fs::read(&registration).unwrap();
    let error = std::fs::read_to_string(&service.startup_error).unwrap();
    assert!(error.contains("YCODING_DB:"), "{error}");
    assert!(error.contains("not a regular file"), "{error}");

    for password in [None, Some("wrong-synthetic-password")] {
        for path in ["/health", "/api/health"] {
            assert_eq!(request(&service.url, path, password, None).0, 401);
        }
        assert_eq!(
            request(&service.url, "/api/service/stop", password, Some("{}")).0,
            401
        );
    }
    assert_eq!(
        request(
            &service.url,
            "/api/service/stop",
            Some(PASSWORD),
            Some("{}")
        )
        .0,
        400
    );
    let (status, body, _) = request(
        &service.url,
        "/api/service/stop",
        Some(PASSWORD),
        Some(r#"{"instanceID":"stale-native-instance"}"#),
    );
    assert_eq!(status, 200);
    assert_eq!(
        field(&parse_json(&body).unwrap(), "accepted"),
        &JsonValue::Bool(false)
    );
    service.assert_status(500);
    assert_eq!(std::fs::read(&registration).unwrap(), original);

    let mut contender_command = command(&service.directory, &service.startup_error);
    contender_command.env("YCODING_DB", service.directory.0.join("invalid-store"));
    let mut contender = Runtime::spawn(contender_command, &["serve", "--service"]);
    assert_eq!(contender.wait().code(), Some(0));
    assert_eq!(contender.stdout(), Vec::<String>::new());
    assert_eq!(std::fs::read(&registration).unwrap(), original);
    assert_eq!(
        std::fs::read_to_string(&service.startup_error).unwrap(),
        error
    );
    service.assert_status(500);

    let body = format!(r#"{{"instanceID":"{}"}}"#, string(&service.info, "id"));
    let (status, body, _) = request(
        &service.url,
        "/api/service/stop",
        Some(PASSWORD),
        Some(&body),
    );
    assert_eq!(status, 200);
    assert_eq!(
        field(&parse_json(&body).unwrap(), "accepted"),
        &JsonValue::Bool(true)
    );
    let diagnostic = service.wait_and_diagnostics();
    assert!(diagnostic.contains("YCODING_DB:"), "{diagnostic}");
    assert!(!registration.exists());
    assert_port_released(&service.url).await;
    assert!(service.directory.0.join("invalid-store").is_dir());
}

#[compio::test]
async fn an_unowned_form_checkpoint_is_skipped_named_and_kept_by_a_healthy_service() {
    let mut service = NativeService::start(BootFailure::UnownedForm);
    service.wait_for_healthy().await;
    let diagnostic = service.stop();
    let directory = service.directory.0.display().to_string();
    let log = service.log();
    let named = log
        .lines()
        .filter(|line| line.contains(r#"stage="pending forms""#))
        .collect::<Vec<_>>();
    assert_eq!(named.len(), 1, "{log}");
    for part in [
        "level=WARN",
        "stored item skipped; it is kept unchanged",
        "session=unknown",
        "item=session/forms/clean-restart",
        r#"reason="a stored record cannot be read""#,
    ] {
        assert!(named[0].contains(part), "{}", named[0]);
    }
    assert!(!named[0].contains(&directory), "{}", named[0]);
    assert!(!log.contains("private-checkpoint-content"), "{log}");
    assert!(
        !diagnostic.contains("private-checkpoint-content"),
        "{diagnostic}"
    );
    assert!(!diagnostic.contains(&directory), "{diagnostic}");
    assert_port_released(&service.url).await;
    let store = Store::open(
        service.directory.0.join("form-checkpoint.redb"),
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
    )
    .unwrap();
    let stored = resources::get_kv(&store.snapshot().unwrap(), &FORMS_KEY.into())
        .unwrap()
        .unwrap();
    assert_eq!(stored.value(), &parse_json(CHECKPOINT).unwrap());
    store.shutdown().unwrap();
}

#[compio::test]
async fn settings_that_cannot_be_read_are_left_out_and_named_by_a_healthy_service() {
    for (failure, source, cause) in [
        (
            BootFailure::MissingConfigurationReference,
            "YCODING_CONFIG_CONTENT",
            "does not exist",
        ),
        #[cfg(unix)]
        (
            BootFailure::ConfigurationDirectory,
            "invalid-configuration",
            "The file cannot be read: Is a directory",
        ),
    ] {
        let mut service = NativeService::start(failure);
        service.wait_for_healthy().await;
        let left_out = service.left_out_settings().await;
        assert_eq!(left_out.len(), 1, "{left_out:?}");
        let message = string(&left_out[0], "message");
        assert!(
            string(&left_out[0], "path").ends_with(source),
            "{left_out:?}"
        );
        assert!(message.contains(cause), "{message}");
        assert!(message.ends_with(ASKS_FIRST), "{message}");
        let diagnostic = service.stop();
        let log = service.log();
        for name in ["missing-model.txt", "invalid-configuration"] {
            assert!(!log.contains(name), "{log}");
            assert!(!diagnostic.contains(name), "{diagnostic}");
        }
        assert!(
            !diagnostic.contains(&service.directory.0.display().to_string()),
            "{diagnostic}"
        );
        assert_eq!(
            service.directory.0.join("invalid-configuration").is_dir(),
            source == "invalid-configuration"
        );
        assert_port_released(&service.url).await;
    }
}

#[compio::test]
async fn failed_store_boot_registration_deletion_stops_owner_and_releases_listener() {
    let mut service = NativeService::start(BootFailure::Store);
    service.wait_for_failed().await;
    let error = std::fs::read_to_string(&service.startup_error).unwrap();
    assert_eq!(error, format!("failed\t{STORE_ERROR}"));
    let registration = service.directory.registration("local");
    std::fs::remove_file(&registration).unwrap();
    let diagnostic = service.wait_and_diagnostics();
    assert!(diagnostic.contains(STORE_ERROR), "{diagnostic}");
    assert!(!diagnostic.contains("invalid-store"), "{diagnostic}");
    assert!(!diagnostic.contains(&service.directory.0.display().to_string()));
    assert!(!registration.exists());
    assert_port_released(&service.url).await;
    assert!(service.directory.0.join("invalid-store").is_dir());
}

#[compio::test]
async fn foreign_registration_replacement_retires_failed_owner_without_removing_replacement() {
    for signal in [None, Some("-TERM"), Some("-INT")] {
        if signal.is_some() && !cfg!(unix) {
            continue;
        }
        let mut service = NativeService::start(BootFailure::Store);
        service.wait_for_failed().await;
        let JsonValue::Object(mut replacement) = service.info.clone() else {
            panic!("expected registration object");
        };
        replacement.insert(
            "id".into(),
            JsonValue::String("foreign-native-instance".into()),
        );
        let replacement = stringify_json(&JsonValue::Object(replacement));
        let registration = service.directory.registration("local");
        std::fs::write(&registration, &replacement).unwrap();
        if let Some(signal) = signal {
            service.runtime.signal(signal);
        }
        let diagnostic = service.wait_and_diagnostics();
        assert!(diagnostic.contains(STORE_ERROR), "{signal:?}: {diagnostic}");
        assert_eq!(std::fs::read_to_string(registration).unwrap(), replacement);
        assert_port_released(&service.url).await;
    }
}

#[compio::test]
async fn foreign_failed_health_with_wrong_epoch_cannot_claim_stale_registration() {
    use axum::{http::StatusCode, response::IntoResponse};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let directory = Directory::new();
    let pid = std::process::id();
    let body = format!(
        r#"{{"healthy":true,"version":"{VERSION}","pid":{pid},"sourceEpoch":"foreign-live-epoch"}}"#
    );
    let authenticated = Arc::new(AtomicBool::new(false));
    let observed = authenticated.clone();
    let router = axum::Router::new().route(
        "/api/health",
        axum::routing::get(move |headers: axum::http::HeaderMap| {
            let body = body.clone();
            let observed = observed.clone();
            async move {
                if !ycoding_runtime::LocalAuth::with_password(PASSWORD).authorized(&headers) {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                observed.store(true, Ordering::Release);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    [("content-type", "application/json")],
                    body,
                )
                    .into_response()
            }
        }),
    );
    let (address, stop, foreign) = spawn_http_server(router);
    let url = format!("http://{address}");
    configure_service(&directory, address.port());
    let registration = directory.registration("local");
    std::fs::create_dir_all(registration.parent().unwrap()).unwrap();
    let original = format!(
        r#"{{"id":"stale-registration-epoch","version":"{VERSION}","pid":{pid},"url":"{url}","password":"{PASSWORD}"}}"#
    );
    std::fs::write(&registration, &original).unwrap();
    let startup_error = directory.0.join("startup-error.txt");
    let mut contender_command = command(&directory, &startup_error);
    let invalid = directory.0.join("invalid-store");
    std::fs::create_dir_all(&invalid).unwrap();
    contender_command.env("YCODING_DB", invalid);
    let mut contender = Runtime::spawn(contender_command, &["serve", "--service"]);
    let status = contender.wait();
    assert_eq!(contender.stdout(), Vec::<String>::new());
    let native_authenticated = authenticated.load(Ordering::Acquire);
    let preserved = std::fs::read_to_string(&registration).unwrap();
    let still_bound = TcpListener::bind(address).unwrap_err().kind();
    let (foreign_status, foreign_body, _) = request(&url, "/api/health", Some(PASSWORD), None);
    stop.send(()).unwrap();
    foreign.join().unwrap();

    assert!(
        native_authenticated,
        "native contender did not authenticate its incumbent probe"
    );
    assert_eq!(status.code(), Some(1));
    assert_eq!(preserved, original);
    assert_eq!(std::fs::read_to_string(registration).unwrap(), original);
    assert_eq!(still_bound, std::io::ErrorKind::AddrInUse);
    assert_eq!(foreign_status, 500);
    assert_eq!(
        string(&parse_json(&foreign_body).unwrap(), "sourceEpoch"),
        "foreign-live-epoch"
    );
    assert_port_released(&url).await;
}

#[cfg(unix)]
#[compio::test]
async fn starting_native_owner_admits_contender_while_real_catalog_read_is_gated() {
    let directory = Directory::new();
    let available = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = available.local_addr().unwrap().port();
    drop(available);
    configure_service(&directory, port);
    let fifo = directory.0.join("gated-models.json");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let mut gate = Runtime::spawn(
        Command::new("sh"),
        &[
            "-c",
            "exec 3>\"$1\"; printf 'catalog-reader-attached\\n'; IFS= read -r release; printf '{}' >&3; exec 3>&-",
            "catalog-gate",
            fifo.to_str().unwrap(),
        ],
    );
    let startup_error = directory.0.join("startup-error.txt");
    let mut owner_command = command(&directory, &startup_error);
    unowned_form(&directory, &mut owner_command);
    owner_command.env("YCODING_MODELS_PATH", &fifo);
    let runtime = Runtime::spawn(owner_command, &["serve", "--service"]);
    assert_eq!(gate.ready(), "catalog-reader-attached");
    let mut service = NativeService::registered(runtime, directory, port, startup_error);
    service.assert_status(503);
    assert!(!service.startup_error.exists());
    for password in [None, Some("wrong-synthetic-password")] {
        assert_eq!(request(&service.url, "/api/health", password, None).0, 401);
        assert_eq!(
            request(&service.url, "/api/service/stop", password, Some("{}")).0,
            401
        );
    }
    let registration = service.directory.registration("local");
    let original = std::fs::read(&registration).unwrap();
    let mut contender_command = command(&service.directory, &service.startup_error);
    missing_reference(&service.directory, &mut contender_command);
    contender_command.env("YCODING_DB", service.directory.0.join("contender.redb"));
    let mut contender = Runtime::spawn(contender_command, &["serve", "--service"]);
    assert_eq!(contender.wait().code(), Some(0));
    assert_eq!(contender.stdout(), Vec::<String>::new());
    assert_eq!(std::fs::read(&registration).unwrap(), original);
    service.assert_status(503);
    assert!(!service.startup_error.exists());

    let body = format!(r#"{{"instanceID":"{}"}}"#, string(&service.info, "id"));
    let (status, body, _) = request(
        &service.url,
        "/api/service/stop",
        Some(PASSWORD),
        Some(&body),
    );
    assert_eq!(status, 200);
    assert_eq!(
        field(&parse_json(&body).unwrap(), "accepted"),
        &JsonValue::Bool(true)
    );
    gate.child
        .stdin
        .take()
        .unwrap()
        .write_all(b"release\n")
        .unwrap();
    assert!(gate.wait().success());
    service.wait_and_diagnostics();
    assert!(!registration.exists());
    assert_port_released(&service.url).await;
}

#[cfg(unix)]
#[compio::test]
async fn enabled_remote_waits_for_ready_and_failed_or_stopped_boot_never_opens_it() {
    use axum::{
        Router,
        extract::Path,
        http::StatusCode,
        routing::{get, post},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use ycoding_core::remote::{Device, Enrollment};

    for outcome in ["ready", "failed", "stopped"] {
        let directory = Directory::new();
        let available = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = available.local_addr().unwrap().port();
        drop(available);
        configure_service(&directory, port);
        let local_url = format!("http://127.0.0.1:{port}");
        let calls = Arc::new(AtomicUsize::new(0));
        let early = Arc::new(AtomicBool::new(false));
        let socket = Arc::new(maitake_sync::WaitQueue::new());
        let observed_calls = calls.clone();
        let observed_early = early.clone();
        let observed_url = local_url.clone();
        let auth = post(move |Path(operation): Path<String>| {
            let calls = observed_calls.clone();
            let early = observed_early.clone();
            let url = observed_url.clone();
            async move {
                if operation != "enroll" {
                    calls.fetch_add(1, Ordering::AcqRel);
                    if request(&url, "/api/health", Some(PASSWORD), None).0 != 200 {
                        early.store(true, Ordering::Release);
                    }
                }
                let expires = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64
                    + 600_000;
                let body = match operation.as_str() {
                    "enroll" => r#"{"deviceID":"device-readiness"}"#.to_owned(),
                    "challenge" => {
                        r#"{"challengeID":"challenge-readiness","nonce":"nonce-readiness"}"#
                            .to_owned()
                    }
                    "token" | "refresh" => format!(
                        r#"{{"accessToken":"synthetic-access","accessExpiresAt":{expires},"refreshToken":"synthetic-refresh","refreshExpiresAt":{expires}}}"#
                    ),
                    _ => panic!("unexpected authentication operation"),
                };
                (StatusCode::OK, body)
            }
        });
        let observed_socket = socket.clone();
        let observed_early = early.clone();
        let observed_url = local_url.clone();
        let router = Router::new().route("/api/devices/{operation}", auth).route(
            "/moq/v5/agent",
            get(move || {
                let socket = observed_socket.clone();
                let early = observed_early.clone();
                let url = observed_url.clone();
                async move {
                    if request(&url, "/api/health", Some(PASSWORD), None).0 != 200 {
                        early.store(true, Ordering::Release);
                    }
                    socket.wake();
                    StatusCode::SERVICE_UNAVAILABLE
                }
            }),
        );
        let (relay_address, stop_relay, relay) = spawn_http_server(router);
        let relay_url = format!("http://{relay_address}");
        let state = directory
            .0
            .join("state")
            .join(ycoding_runtime::launch::namespace("local"));
        Device::new(&state)
            .unwrap()
            .enroll(
                Enrollment {
                    relay_origin: relay_url,
                    enrollment_id: "readiness-enrollment".into(),
                    code: "ABCD-EFGH-JKLM-NPQR-STUV".into(),
                    name: Some("Readiness fixture".into()),
                    replace: false,
                },
                1,
            )
            .await
            .unwrap();
        std::fs::write(state.join("remote.json"), r#"{"enabled":true}"#).unwrap();

        let startup_error = directory.0.join("startup-error.txt");
        let mut owner = command(&directory, &startup_error);
        let gate = if outcome == "failed" {
            fail_store(&directory, &mut owner);
            None
        } else {
            let fifo = directory.0.join("gated-models.json");
            assert!(
                Command::new("mkfifo")
                    .arg(&fifo)
                    .status()
                    .unwrap()
                    .success()
            );
            owner.env("YCODING_MODELS_PATH", &fifo);
            Some(Runtime::spawn(
                Command::new("sh"),
                &[
                    "-c",
                    "exec 3>\"$1\"; printf 'catalog-reader-attached\\n'; IFS= read -r release; printf '{}' >&3; exec 3>&-",
                    "catalog-gate",
                    fifo.to_str().unwrap(),
                ],
            ))
        };
        let runtime = Runtime::spawn(owner, &["serve", "--service"]);
        if let Some(gate) = &gate {
            assert_eq!(gate.ready(), "catalog-reader-attached");
        }
        let mut service = NativeService::registered(runtime, directory, port, startup_error);
        if gate.is_some() {
            service.assert_status(503);
        }
        assert_eq!(calls.load(Ordering::Acquire), 0);
        let stop_body = format!(r#"{{"instanceID":"{}"}}"#, string(&service.info, "id"));
        if outcome == "stopped" {
            assert_eq!(
                request(
                    &service.url,
                    "/api/service/stop",
                    Some(PASSWORD),
                    Some(&stop_body)
                )
                .0,
                200
            );
        }
        if let Some(mut gate) = gate {
            gate.child
                .stdin
                .take()
                .unwrap()
                .write_all(b"release\n")
                .unwrap();
            assert!(gate.wait().success());
        }
        match outcome {
            "ready" => {
                assert!(service.runtime.ready().starts_with("server listening on "));
                ycoding_core::exec::timeout(Duration::from_secs(30), socket.wait())
                    .await
                    .unwrap()
                    .unwrap();
                assert!(calls.load(Ordering::Acquire) >= 2);
                assert!(!early.load(Ordering::Acquire));
                assert_eq!(
                    request(
                        &service.url,
                        "/api/service/stop",
                        Some(PASSWORD),
                        Some(&stop_body)
                    )
                    .0,
                    200
                );
            }
            "failed" => {
                service.wait_for_failed().await;
                assert_eq!(calls.load(Ordering::Acquire), 0);
                assert_eq!(
                    request(
                        &service.url,
                        "/api/service/stop",
                        Some(PASSWORD),
                        Some(&stop_body)
                    )
                    .0,
                    200
                );
            }
            "stopped" => {}
            _ => unreachable!(),
        }
        service.wait_and_diagnostics();
        if outcome != "ready" {
            assert_eq!(calls.load(Ordering::Acquire), 0);
        }
        stop_relay.send(()).unwrap();
        relay.join().unwrap();
        assert_port_released(&service.url).await;
    }
}

#[path = "../src/connector/lock.rs"]
mod connector_lock;

#[test]
fn remote_connector_lock_reclaims_stale_files_and_releases_ownership() {
    let directory = Directory::new();
    let path = directory.0.join("remote-connector.lock");
    std::fs::write(&path, "stale-owner").unwrap();
    let connector_lock::Acquisition::Owned(owner) = connector_lock::acquire(&path).unwrap() else {
        panic!("unlocked stale file prevented acquisition");
    };
    let expected = std::process::id().to_string();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert!(matches!(
        connector_lock::acquire(&path),
        Ok(connector_lock::Acquisition::Contended)
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    drop(owner);
    assert!(matches!(
        connector_lock::acquire(&path),
        Ok(connector_lock::Acquisition::Owned(_))
    ));
}

#[cfg(unix)]
#[test]
fn remote_connector_lock_rejects_links_and_directories_without_mutating_them() {
    let directory = Directory::new();
    let target = directory.0.join("retained");
    std::fs::write(&target, "retained-content").unwrap();
    let link = directory.0.join("remote-connector.lock");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(connector_lock::acquire(&link).is_err());
    assert!(connector_lock::acquire(&directory.0).is_err());
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "retained-content"
    );
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
}

#[cfg(unix)]
#[compio::test]
async fn remote_connector_has_one_owner_across_local_server_channels() {
    use axum::{Router, extract::Path, http::StatusCode, routing::post};
    use std::sync::Arc;
    use ycoding_core::remote::{Device, Enrollment};

    let directory = Directory::new();
    let (attempts, attempted) = async_channel::unbounded();
    let released = Arc::new(maitake_sync::WaitQueue::new());
    let release_auth = released.clone();
    let auth = post(move |Path(operation): Path<String>| {
        let attempts = attempts.clone();
        let released = released.clone();
        async move {
            if operation == "enroll" {
                return (StatusCode::OK, r#"{"deviceID":"device-owner"}"#.to_owned());
            }
            attempts.try_send(operation).unwrap();
            let _ = released.wait().await;
            (StatusCode::SERVICE_UNAVAILABLE, String::new())
        }
    });
    let (relay_address, stop_relay, relay) =
        spawn_http_server(Router::new().route("/api/devices/{operation}", auth));
    let relay_url = format!("http://{relay_address}");
    let state = directory.0.join("state/ycoding");
    Device::new(&state)
        .unwrap()
        .enroll(
            Enrollment {
                relay_origin: relay_url,
                enrollment_id: "owner-enrollment".into(),
                code: "ABCD-EFGH-JKLM-NPQR-STUV".into(),
                name: Some("Owner fixture".into()),
                replace: false,
            },
            1,
        )
        .await
        .unwrap();
    std::fs::write(state.join("remote.json"), r#"{"enabled":true}"#).unwrap();

    let mut local = directory.command(VERSION, "local");
    local.env("YCODING_DISABLE_CHANNEL_DB", "false");
    let mut local = Runtime::spawn(local, &["--stdio", "--port", "0"]);
    let local_ready = local.ready();
    assert!(local_ready.starts_with("{\"url\":"), "{local_ready}");
    assert_eq!(attempted.recv().await.as_deref(), Ok("challenge"));

    let mut dev = directory.command(VERSION, "dev");
    dev.env("YCODING_DISABLE_CHANNEL_DB", "false");
    let mut dev = Runtime::spawn(dev, &["--stdio", "--port", "0"]);
    let dev_ready = dev.ready();
    assert!(dev_ready.starts_with("{\"url\":"), "{dev_ready}");
    assert!(
        ycoding_core::exec::timeout(Duration::from_millis(300), attempted.recv())
            .await
            .is_err(),
        "a second local server attempted to authenticate the same remote device"
    );

    release_auth.wake_all();
    dev.child.stdin.take();
    local.child.stdin.take();
    let _ = dev.wait();
    let _ = local.wait();
    let _ = stop_relay.send(());
    relay.join().unwrap();
}
