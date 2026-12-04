use super::*;
use crate::{
    dots::{
        carrier::{
            executor_rpc::wire_fs::decode_base64,
            relay_tests::Harness,
            supervisor::{Diagnostics, Opened, ServeFailed, Sessions, Summary},
            test_support::{HostFixture, clock},
        },
        native_library,
    },
    production::{
        owner::{Context, ProductionOwner},
        tests::fixture,
    },
};
use std::{
    collections::BTreeMap,
    future::Future,
    path::Path,
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::task::JoinHandle;
use ycoding_core::{
    cca::executor::{
        PrepareExecutorError, PrepareExecutorInput, PreparedExecutor, prepare_executor,
    },
    session::execution,
    ycoding_schema::{JsonValue, ObjectEncoder, parse_json, session, stringify_json},
};

#[path = "native_events.rs"]
mod native_events;
#[path = "ordinary.rs"]
mod ordinary;

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "ycoding-prepared-composition-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        std::fs::create_dir(directory.join("home")).unwrap();
        std::fs::create_dir(directory.join("data")).unwrap();
        Self(std::fs::canonicalize(directory).unwrap())
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Fixture {
    host: HostFixture,
    locations: Locations,
    sessions: SessionStore,
    library: Arc<dyn LibraryProvider>,
    prepared: Arc<PreparedExecutor>,
    _production: crate::production::tests::Fixture,
    directory: Directory,
    home: PathBuf,
    direct_runtime: Arc<crate::dots::carrier::executor_rpc::direct_mcp::Runtime>,
    dispatcher: Arc<crate::Dispatcher>,
    environment: Arc<crate::Environment>,
    local_invocations: Arc<AtomicUsize>,
    local_admissions: Arc<AtomicUsize>,
}

struct IdleLocations;
struct IdleRunner;

impl execution::Locations for IdleLocations {
    fn get(
        &self,
        _: &session::Info,
    ) -> Result<Arc<dyn execution::Runner>, ycoding_core::session::run_coordinator::Error> {
        Ok(Arc::new(IdleRunner))
    }
}

impl execution::Runner for IdleRunner {
    fn drain(
        &self,
        _: ycoding_core::session::run_coordinator::DrainRequest,
    ) -> ycoding_core::session::run_coordinator::RunFuture {
        Box::pin(async { Ok(()) })
    }
}

impl Fixture {
    async fn new(context: &Context) -> Self {
        let directory = Directory::new();
        let production = fixture(
            r#"{"permissions":[{"action":"webfetch","resource":"*","effect":"deny"}]}"#,
            "{}",
        );
        let sessions = production.sessions();
        let client = production.client();
        let execution = match execution::Execution::global() {
            Some(execution) => execution,
            None => execution::Execution::install(
                SessionStore::new(client.clone()),
                Arc::new(IdleLocations),
                ycoding_core::job::Jobs::new(),
                None,
            )
            .unwrap(),
        };
        production.install_orchestration(execution);
        let locations = production.locations();
        let (root, held) = production.root_location(&locations);
        let project = PathBuf::from(root.location.directory.as_lossless().as_str().unwrap());
        let home = project.parent().unwrap().to_path_buf();
        let data = directory.0.join("data");
        let ca = directory.0.join("proxy-ca");
        let startup = BTreeMap::from([("SHELL".into(), "/bin/ycoding-prepared-test-shell".into())]);
        let prepared = match prepare_executor(PrepareExecutorInput {
            home_directory: &home,
            data_directory: &data,
            network_proxy_ca_directory: &ca,
            startup_environment: &startup,
        }) {
            Ok(prepared) => Arc::new(prepared),
            Err(PrepareExecutorError::Held { prerequisite, .. }) => {
                panic!("Core preparation held: {prerequisite}")
            }
            Err(PrepareExecutorError::Failed(error)) => {
                panic!("Core preparation failed: {error}")
            }
        };
        let library = native_library::provider(native_library::Options {
            locations: locations.downgrade(),
            sessions: sessions.clone(),
            owner: context.handle(),
        });
        let mut roots = ycoding_core::resources::config::Roots::development(
            &directory.0.join("direct-runtime"),
        )
        .unwrap();
        roots.initialize().unwrap();
        roots.home = home.clone();
        roots.os_home = home.clone();
        let configuration = crate::Configuration {
            agents: held.agents.snapshot(),
            publisher: Arc::new(|_| Ok(())),
            helpers: None,
            guardrails: ycoding_core::process::guardrails::Settings {
                paths: ycoding_core::process::guardrails::Paths {
                    workdir: home.to_string_lossy().as_ref().into(),
                    project: project.to_string_lossy().as_ref().into(),
                    home: home.to_string_lossy().as_ref().into(),
                    tmpdir: Some(directory.0.to_string_lossy().as_ref().into()),
                    trusted_paths: Vec::new(),
                },
                global_roots: Vec::new(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Default::default(),
                decide_reviews: false,
                decide_hard_reviews: false,
            },
            snapshots: crate::SnapshotSettings {
                git: Arc::new(git::Service::new(1024)),
                data: directory.0.join("snapshots"),
                enabled: false,
            },
        };
        let clock: Arc<dyn ycoding_core::session::runner::Clock> =
            Arc::new(ycoding_core::session::runner::WallClock);
        std::fs::create_dir_all(directory.0.join("state")).unwrap();
        let mut core = crate::Core::new(
            client,
            execution,
            configuration,
            ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
            directory.0.join("state"),
        );
        core.locations = locations.clone();
        core.configuration = Some(production.configuration_reader(locations.clone()));
        core.roots = Some(roots);
        let local_invocations = Arc::new(AtomicUsize::new(0));
        let local_admissions = Arc::new(AtomicUsize::new(0));
        let mut dispatcher = crate::standard().unwrap();
        dispatcher.observe_local_invocations({
            let local_invocations = local_invocations.clone();
            move |_| {
                local_invocations.fetch_add(1, Ordering::Relaxed);
            }
        });
        dispatcher.observe_local_admissions({
            let local_admissions = local_admissions.clone();
            move |_| {
                local_admissions.fetch_add(1, Ordering::Relaxed);
            }
        });
        let dispatcher = Arc::new(dispatcher);
        let environment = Arc::new(crate::Environment {
            services: crate::Services {
                identity: crate::services::Identity {
                    version: "direct-mcp-test".into(),
                    pid: std::process::id() as u64,
                    source_epoch: "direct-mcp-test".into(),
                },
                auth: crate::LocalAuth::disabled(),
                cors: Vec::new(),
                budgets: Default::default(),
                core: Some(core),
            },
            urls: Vec::new(),
            subscriptions: Default::default(),
            uploads: Default::default(),
        });
        let direct_runtime = Arc::new(
            crate::dots::carrier::executor_rpc::direct_mcp::Runtime::new(
                sessions.clone(),
                locations.clone(),
                dispatcher.clone(),
                environment.clone(),
            ),
        );
        Self {
            host: HostFixture::with_location(&locations, root.id, held).await,
            locations,
            sessions,
            library,
            prepared,
            _production: production,
            directory,
            home,
            direct_runtime,
            dispatcher,
            environment,
            local_invocations,
            local_admissions,
        }
    }

    fn composition(&self) -> Composition {
        Composition {
            host: self.host.host.clone(),
            expected: self.host.host.configuration().unwrap(),
            locations: self.locations.clone(),
            sessions: self.sessions.clone(),
            git: Arc::new(git::Service::new(1024)),
            environment_id: "environment-fixture".into(),
            home: self.home.clone(),
            data: self.directory.0.join("data"),
            prepared: self.prepared.clone(),
            network_proxy_ca_directory: Some(self.directory.0.join("proxy-ca")),
            answer_process: None,
            library: Some(self.library.clone()),
            review_directories: None,
            authorization_timeout: None,
            codex_home_env: None,
            system_config_path: None,
            direct_mcp: Some({
                let runtime = self.direct_runtime.clone();
                Arc::new(move |executor| Ok(runtime.endpoint(executor)))
            }),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.locations.close().unwrap();
    }
}

fn owned(test: impl FnOnce(Context) -> Pin<Box<dyn Future<Output = ()>>>) {
    const CHILD: &str = "YCODING_DOTS_COMPOSITION_TEST_PROCESS";
    if std::env::var_os(CHILD).is_none() {
        let name = std::thread::current()
            .name()
            .expect("composition test thread must be named")
            .trim_start_matches("ycoding_runtime::")
            .to_owned();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name.as_str(), "--nocapture"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "isolated composition test exited with {status}"
        );
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let joined = ProductionOwner::scope(&runtime, |owner| {
        let context = runtime
            .block_on(owner.production_context().unwrap())
            .unwrap();
        runtime.block_on(test(context));
    });
    joined
        .body
        .unwrap_or_else(|_| panic!("composition test body failed"));
    joined.cleanup.result().unwrap();
}

const STREAM: &str = "composed-executor-fixture";
const MCP_PROTOCOL: &str = "2026-07-28";

struct Served {
    carrier: Harness,
    sessions: Arc<Sessions>,
    service: JoinHandle<Result<(), ServeFailed>>,
    send_seq: u32,
    next_id: u32,
}

impl Served {
    async fn new(fixture: &Fixture) -> Self {
        Self::start(fixture, true).await
    }

    async fn ordinary(fixture: &Fixture) -> Self {
        Self::start(fixture, false).await
    }

    async fn start(fixture: &Fixture, direct: bool) -> Self {
        let configuration = fixture.host.grant_scope().await;
        let mut composition = fixture.composition();
        if !direct {
            composition.direct_mcp = None;
        }
        composition.system_config_path = Some(fixture.directory.0.join("system-config.toml"));
        let environment_id = composition.environment_id.clone();
        let serving = composition.into_serving().unwrap();
        let (clock, _) = clock();
        let diagnostics = Diagnostics::new(Arc::new(|_| {}));
        let sessions = Sessions::new(Arc::new(clock), 0, diagnostics.clone());
        let mut carrier = Harness::standard();
        let channel = carrier.open(STREAM).await;
        let service = tokio::spawn((serving.serve)(Opened {
            channel,
            configuration,
            sessions: sessions.clone(),
            environment_id,
            summary: Summary::default(),
            diagnostics,
        }));
        let mut peer = Self {
            carrier,
            sessions,
            service,
            send_seq: 0,
            next_id: 1,
        };
        let ack = peer
            .request(
                "initialize",
                parse_json(r#"{"clientName":"synthetic"}"#).unwrap(),
            )
            .await;
        let initialized = serving_result(&ack);
        assert!(!serving_text(initialized, "sessionId").is_empty());
        assert_eq!(
            serving_field(
                serving_field(
                    serving_field(initialized, "environmentInfo"),
                    "capabilities"
                ),
                "environmentConfigRead",
            ),
            &JsonValue::Bool(true)
        );
        peer.send_json(parse_json(r#"{"method":"initialized","params":{}}"#).unwrap());
        peer
    }

    fn send_json(&mut self, value: JsonValue) {
        self.carrier
            .message(STREAM, self.send_seq, stringify_json(&value).as_bytes());
        self.send_seq += 1;
    }

    async fn request(&mut self, method: &str, params: JsonValue) -> JsonValue {
        let id = self.next_id;
        self.next_id += 1;
        self.send_json(
            ObjectEncoder::new()
                .field("id", &f64::from(id))
                .field("method", method)
                .field("params", &params)
                .finish(),
        );
        self.carrier.response(STREAM, id).await
    }

    async fn read_environment_config(&mut self, directory: &Path) -> JsonValue {
        let cwd = url::Url::from_file_path(directory).unwrap();
        self.request(
            "environmentConfig/read",
            parse_json(&format!(
                r#"{{"cwd":"{cwd}","configPaths":[["mcp_servers"]],"requirementsPaths":[["mcp_servers"]]}}"#,
            ))
            .unwrap(),
        )
        .await
    }

    async fn mcp_request(&mut self, url: &url::Url, body: JsonValue) -> JsonValue {
        assert!(
            url.scheme() == "https" && url.domain().is_some_and(|host| host.ends_with(".invalid"))
        );
        assert!(url.username().is_empty() && url.password().is_none());
        let method = serving_text(&body, "method");
        let name = serving_get(&body, "params").and_then(|params| match method {
            "tools/call" => serving_get(params, "name"),
            "resources/read" => serving_get(params, "uri"),
            _ => None,
        });
        let headers = [
            ("content-type", Some("application/json")),
            ("accept", Some("application/json, text/event-stream")),
            ("mcp-protocol-version", Some(MCP_PROTOCOL)),
            ("mcp-method", Some(method)),
            (
                "mcp-name",
                name.and_then(|value| match value {
                    JsonValue::String(text) => text.as_str(),
                    _ => None,
                }),
            ),
        ]
        .into_iter()
        .filter_map(|(name, value)| {
            Some(
                ObjectEncoder::new()
                    .field("name", name)
                    .field("value", value?)
                    .finish(),
            )
        })
        .collect::<Vec<_>>();
        let body = crate::dots::carrier::wire::encode_base64(stringify_json(&body).as_bytes());
        let id = format!("mcp-fixture-{}", self.next_id);
        self.request(
            "http/request",
            ObjectEncoder::new()
                .field("method", "POST")
                .field("url", url.as_str())
                .field("headers", &headers)
                .field("bodyBase64", body.as_str())
                .field("requestId", id.as_str())
                .field("redirectPolicy", "stop")
                .finish(),
        )
        .await
    }

    async fn close(self) {
        self.carrier.close().await;
        self.service.await.unwrap().unwrap();
        self.sessions.shutdown().await.unwrap();
    }
}

fn serving_get<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(object) => object.get(&name.into()),
        _ => None,
    }
}

fn serving_field<'a>(value: &'a JsonValue, name: &str) -> &'a JsonValue {
    serving_get(value, name).unwrap_or_else(|| panic!("missing {name}: {}", stringify_json(value)))
}

fn serving_result(response: &JsonValue) -> &JsonValue {
    serving_field(response, "result")
}

fn serving_text<'a>(value: &'a JsonValue, name: &str) -> &'a str {
    let JsonValue::String(text) = serving_field(value, name) else {
        panic!("{name} is not a string");
    };
    text.as_str().unwrap()
}

fn serving_array<'a>(value: &'a JsonValue, name: &str) -> &'a [JsonValue] {
    let JsonValue::Array(items) = serving_field(value, name) else {
        panic!("{name} is not an array");
    };
    items
}

fn listed_sessions(value: &JsonValue) -> &[JsonValue] {
    serving_array(serving_field(value, "data"), "data")
}

fn session_data(value: &JsonValue) -> &JsonValue {
    serving_field(value, "data")
}

fn session_directory(value: &JsonValue) -> &str {
    serving_text(serving_field(value, "location"), "directory")
}

fn projected_mcp_servers(response: &JsonValue) -> BTreeMap<String, String> {
    let layers = serving_array(serving_field(serving_result(response), "config"), "layers");
    let mut tables = BTreeMap::new();
    for layer in layers {
        let mut current = None;
        for line in serving_text(layer, "toml").split_inclusive('\n') {
            if line.trim().starts_with('[') {
                current = line
                    .trim()
                    .strip_prefix("[mcp_servers.")
                    .and_then(|value| value.strip_suffix(']'));
            } else if let Some(name) = current {
                tables
                    .entry(name.to_owned())
                    .or_insert_with(String::new)
                    .push_str(line);
            }
        }
    }
    tables
}

fn projected_mcp_url(servers: &BTreeMap<String, String>, name: &str) -> Option<url::Url> {
    let table = servers.get(name)?;
    let value = table
        .lines()
        .filter_map(|line| line.split_once('='))
        .find_map(|(key, value)| (key.trim() == "url").then(|| value.trim()))?;
    let JsonValue::String(value) = parse_json(value).ok()? else {
        return None;
    };
    url::Url::parse(value.as_str()?).ok()
}

fn mcp_response(response: &JsonValue, id: u32) -> JsonValue {
    let http = serving_result(response);
    assert_eq!(serving_field(http, "status"), &JsonValue::Number(200.0));
    let bytes = decode_base64(serving_text(http, "bodyBase64")).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    let payload = if text.trim_start().starts_with('{') {
        text
    } else {
        text.lines()
            .find_map(|line| line.strip_prefix("data:"))
            .expect("expected one MCP response")
    };
    let response = parse_json(payload).unwrap();
    assert_eq!(serving_text(&response, "jsonrpc"), "2.0");
    assert_eq!(
        serving_field(&response, "id"),
        &JsonValue::Number(f64::from(id))
    );
    serving_result(&response).clone()
}

async fn named_tool(
    served: &mut Served,
    url: &url::Url,
    id: u32,
    name: &str,
    arguments: JsonValue,
) -> JsonValue {
    let params = ObjectEncoder::new()
        .field("name", name)
        .field("arguments", &arguments)
        .field("_meta", &mcp_meta())
        .finish();
    let body = ObjectEncoder::new()
        .field("jsonrpc", "2.0")
        .field("id", &f64::from(id))
        .field("method", "tools/call")
        .field("params", &params)
        .finish();
    let response = served.mcp_request(url, body).await;
    let result = mcp_response(&response, id);
    assert_ne!(
        serving_get(&result, "isError"),
        Some(&JsonValue::Bool(true)),
        "{name}: {}",
        stringify_json(&result)
    );
    if let Some(content) = serving_get(&result, "structuredContent") {
        return content.clone();
    }
    let [content] = serving_array(&result, "content") else {
        panic!("{name}: expected one tool result");
    };
    assert_eq!(serving_text(content, "type"), "text");
    parse_json(serving_text(content, "text")).unwrap()
}

async fn rejected_tool(
    served: &mut Served,
    url: &url::Url,
    id: u32,
    name: &str,
    arguments: JsonValue,
) -> JsonValue {
    let params = ObjectEncoder::new()
        .field("name", name)
        .field("arguments", &arguments)
        .field("_meta", &mcp_meta())
        .finish();
    let body = ObjectEncoder::new()
        .field("jsonrpc", "2.0")
        .field("id", &f64::from(id))
        .field("method", "tools/call")
        .field("params", &params)
        .finish();
    let response = served.mcp_request(url, body).await;
    let result = mcp_response(&response, id);
    assert_eq!(
        serving_get(&result, "isError"),
        Some(&JsonValue::Bool(true))
    );
    result
}

fn mcp_meta() -> JsonValue {
    ObjectEncoder::new()
        .field("io.modelcontextprotocol/protocolVersion", MCP_PROTOCOL)
        .field(
            "io.modelcontextprotocol/clientCapabilities",
            &ObjectEncoder::new().finish(),
        )
        .field(
            "io.modelcontextprotocol/clientInfo",
            &ObjectEncoder::new()
                .field("name", "composition-test")
                .field("version", "1")
                .finish(),
        )
        .finish()
}

#[test]
fn native_preparation_does_not_read_proxy_certificate_files() {
    let directory = Directory::new();
    let ca = directory.0.join("invalid-ca.pem");
    std::fs::write(&ca, "not a certificate").unwrap();
    let prepared = ycoding_core::cca::executor::prepare_native_dots_executor(
        &directory.0,
        &directory.0,
        &BTreeMap::from([("SSL_CERT_FILE".to_owned(), ca.to_str().unwrap().to_owned())]),
    )
    .unwrap();
    assert!(
        prepared
            .environment_info()
            .capabilities
            .credential_masking
            .is_none()
    );
}

#[test]
fn advertised_metadata_is_the_frozen_core_snapshot_without_scope_effects() {
    owned(|context| {
        Box::pin(async move {
            let fixture = Fixture::new(&context).await;
            let baseline_subscriptions = fixture.host.subscriptions();
            assert_eq!(
                baseline_subscriptions, 1,
                "the native Host retains its backend event listener"
            );
            let expected = environment_info(fixture.prepared.environment_info());
            let composition = fixture.composition();
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            let serving = composition.into_serving().unwrap();
            assert_eq!(serving.advertised, expected);
            assert_eq!(
                serving.advertised.shell.path.as_str(),
                Some("/bin/ycoding-prepared-test-shell")
            );
            assert_eq!(
                serving.advertised.capabilities.environment_config_read,
                Some(true)
            );
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            assert_eq!(fixture.host.admission_counts(), (0, 0));
            assert!(!fixture.directory.0.join("proxy-ca").exists());
        })
    });
}

#[test]
fn each_session_factory_binding_preserves_prepared_metadata_and_independent_close() {
    owned(|context| {
        Box::pin(async move {
            let fixture = Fixture::new(&context).await;
            let baseline_subscriptions = fixture.host.subscriptions();
            assert_eq!(
                baseline_subscriptions, 1,
                "the native Host retains its backend event listener"
            );
            let expected = environment_info(fixture.prepared.environment_info());
            let composition = fixture.composition();
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            let (advertised, factory) = composition.into_session_factory().unwrap();
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            assert_eq!(advertised, expected);
            let first = factory().unwrap();
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            assert_eq!((first.environment_info)().await.unwrap(), expected);
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            (first.close)().await.unwrap();
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            let second = factory().unwrap();
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            assert_eq!((second.environment_info)().await.unwrap(), expected);
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            (second.close)().await.unwrap();
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            assert_eq!(fixture.host.admission_counts(), (0, 0));
            assert!(!fixture.directory.0.join("proxy-ca").exists());
        })
    });
}

#[test]
fn dot_executor_discovers_a_direct_ycoding_mcp_server() {
    owned(|context| {
        Box::pin(async move {
            let fixture = Fixture::new(&context).await;
            let mut served = Served::new(&fixture).await;
            let response = served.read_environment_config(&fixture.home).await;
            let servers = projected_mcp_servers(&response);
            let Some(url) = projected_mcp_url(&servers, "ycoding_app") else {
                served.close().await;
                panic!(
                    "attached production environmentConfig/read did not advertise the YCoding virtual MCP server; modern discovery, catalog, and direct calls were not reached"
                );
            };
            assert_eq!(url.as_str(), "https://ycoding.invalid/mcp");
            assert!(
                !servers["ycoding_app"]
                    .lines()
                    .any(|line| line.trim_start().starts_with("command ="))
            );
            let discovered = served
                .mcp_request(
                    &url,
                    ObjectEncoder::new()
                        .field("jsonrpc", "2.0")
                        .field("id", &1.0)
                        .field("method", "server/discover")
                        .field(
                            "params",
                            &ObjectEncoder::new().field("_meta", &mcp_meta()).finish(),
                        )
                        .finish(),
                )
                .await;
            let discovered = mcp_response(&discovered, 1);
            let versions = serving_array(&discovered, "supportedVersions");
            assert_eq!(versions, &[JsonValue::String(MCP_PROTOCOL.into())]);
            assert_eq!(serving_text(&discovered, "resultType"), "complete");
            assert_eq!(serving_text(&discovered, "cacheScope"), "private");
            let catalog = served
                .mcp_request(
                    &url,
                    ObjectEncoder::new()
                        .field("jsonrpc", "2.0")
                        .field("id", &2.0)
                        .field("method", "tools/list")
                        .field(
                            "params",
                            &ObjectEncoder::new().field("_meta", &mcp_meta()).finish(),
                        )
                        .finish(),
                )
                .await;
            let catalog = mcp_response(&catalog, 2);
            let mut names = serving_array(&catalog, "tools")
                .iter()
                .map(|tool| serving_text(tool, "name"))
                .collect::<Vec<_>>();
            names.sort_unstable();
            for required in [
                "workspace_list",
                "session_create",
                "session_archive",
                "session_get",
                "session_interrupt",
                "session_list",
                "session_pending_steer",
                "session_prompt",
                "session_remove",
                "session_rename",
                "session_tool_call",
                "session_tools_list",
                "session_unarchive",
            ] {
                assert!(names.binary_search(&required).is_ok(), "missing {required}");
            }

            let listed = named_tool(
                &mut served,
                &url,
                3,
                "session_list",
                parse_json("{}").unwrap(),
            )
            .await;
            let root = fixture.host.root.as_lossless().as_str().unwrap();
            let list_entry = listed_sessions(&listed)
                .iter()
                .find(|entry| serving_text(entry, "id") == root)
                .expect("fixture root was not listed");
            let directory = session_directory(list_entry);
            let inspected = named_tool(
                &mut served,
                &url,
                4,
                "session_get",
                ObjectEncoder::new().field("sessionID", root).finish(),
            )
            .await;
            assert_eq!(serving_text(session_data(&inspected), "id"), root);
            assert_eq!(session_directory(session_data(&inspected)), directory);
            let created_id = "ses_hosted_mcp_fixture";
            let created = named_tool(
                &mut served,
                &url,
                5,
                "session_create",
                ObjectEncoder::new()
                    .field("requestID", "fixture-create")
                    .field(
                        "input",
                        &ObjectEncoder::new()
                            .field("id", created_id)
                            .field("directory", directory)
                            .field("agent", "god")
                            .field("title", "Hosted MCP fixture")
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            assert_eq!(serving_text(session_data(&created), "id"), created_id);
            assert_eq!(
                serving_text(session_data(&created), "title"),
                "Hosted MCP fixture"
            );
            assert_eq!(session_directory(session_data(&created)), directory);
            let file = fixture.directory.0.join("not-a-directory");
            std::fs::write(&file, "fixture").unwrap();
            for (request_id, id, directory) in [
                (
                    "fixture-create-relative",
                    "ses_hosted_mcp_relative",
                    "relative",
                ),
                (
                    "fixture-create-missing",
                    "ses_hosted_mcp_missing",
                    fixture.directory.0.join("missing").to_str().unwrap(),
                ),
                (
                    "fixture-create-file",
                    "ses_hosted_mcp_file",
                    file.to_str().unwrap(),
                ),
            ] {
                rejected_tool(
                    &mut served,
                    &url,
                    7,
                    "session_create",
                    ObjectEncoder::new()
                        .field("requestID", request_id)
                        .field(
                            "input",
                            &ObjectEncoder::new()
                                .field("id", id)
                                .field("directory", directory)
                                .finish(),
                        )
                        .finish(),
                )
                .await;
            }
            let relisted = named_tool(
                &mut served,
                &url,
                3,
                "session_list",
                parse_json("{}").unwrap(),
            )
            .await;
            assert!(
                listed_sessions(&relisted)
                    .iter()
                    .any(|entry| serving_text(entry, "id") == created_id),
                "reusing a settled JSON-RPC ID returned a stale Session list"
            );
            let tools = named_tool(
                &mut served,
                &url,
                8,
                "session_tools_list",
                ObjectEncoder::new().field("sessionID", created_id).finish(),
            )
            .await;
            let JsonValue::Array(tools) = tools else {
                panic!("Session tool listing was not an array");
            };
            let tool_names = tools
                .iter()
                .map(|tool| serving_text(tool, "name"))
                .collect::<Vec<_>>();
            assert!(
                tool_names.contains(&"subagent_control"),
                "the direct Session catalog did not expose subagent_control: {tool_names:?}"
            );
            let listed_children = named_tool(
                &mut served,
                &url,
                9,
                "session_tool_call",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-subagent-list")
                    .field("name", "subagent_control")
                    .field(
                        "input",
                        &ObjectEncoder::new().field("action", "list").finish(),
                    )
                    .finish(),
            )
            .await;
            assert_eq!(serving_text(&listed_children, "action"), "list");
            rejected_tool(
                &mut served,
                &url,
                10,
                "session_tool_call",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-denied-webfetch")
                    .field("name", "webfetch")
                    .field(
                        "input",
                        &ObjectEncoder::new()
                            .field("url", "https://example.invalid")
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            rejected_tool(
                &mut served,
                &url,
                11,
                "session_tool_call",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-foreign-subagent")
                    .field("name", "subagent_control")
                    .field(
                        "input",
                        &ObjectEncoder::new()
                            .field("action", "cancel")
                            .field("sessionID", root)
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            let prompted = named_tool(
                &mut served,
                &url,
                12,
                "session_prompt",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-prompt")
                    .field(
                        "input",
                        &ObjectEncoder::new()
                            .field(
                                "payload",
                                &ObjectEncoder::new()
                                    .field("id", "msg_hosted_mcp_fixture")
                                    .field("text", "Synthetic prompt")
                                    .finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            assert_eq!(
                serving_text(session_data(&prompted), "sessionID"),
                created_id
            );
            assert_eq!(
                serving_text(session_data(&prompted), "id"),
                "msg_hosted_mcp_fixture"
            );
            named_tool(
                &mut served,
                &url,
                13,
                "session_pending_steer",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-steer")
                    .field(
                        "input",
                        &ObjectEncoder::new()
                            .field(
                                "params",
                                &ObjectEncoder::new()
                                    .field("messageID", "msg_hosted_mcp_fixture")
                                    .finish(),
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            named_tool(
                &mut served,
                &url,
                14,
                "session_rename",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-rename")
                    .field(
                        "input",
                        &ObjectEncoder::new()
                            .field("title", "Renamed hosted MCP fixture")
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            rejected_tool(
                &mut served,
                &url,
                15,
                "session_rename",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-rename")
                    .field(
                        "input",
                        &ObjectEncoder::new()
                            .field("title", "Conflicting hosted MCP fixture")
                            .finish(),
                    )
                    .finish(),
            )
            .await;
            named_tool(
                &mut served,
                &url,
                16,
                "session_archive",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-archive")
                    .finish(),
            )
            .await;
            named_tool(
                &mut served,
                &url,
                17,
                "session_unarchive",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-unarchive")
                    .finish(),
            )
            .await;
            let renamed = named_tool(
                &mut served,
                &url,
                18,
                "session_get",
                ObjectEncoder::new().field("sessionID", created_id).finish(),
            )
            .await;
            assert_eq!(
                serving_text(session_data(&renamed), "title"),
                "Renamed hosted MCP fixture"
            );
            named_tool(
                &mut served,
                &url,
                19,
                "session_interrupt",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-interrupt")
                    .finish(),
            )
            .await;
            named_tool(
                &mut served,
                &url,
                20,
                "session_remove",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-remove")
                    .finish(),
            )
            .await;
            named_tool(
                &mut served,
                &url,
                21,
                "session_remove",
                ObjectEncoder::new()
                    .field("sessionID", created_id)
                    .field("requestID", "fixture-remove")
                    .finish(),
            )
            .await;
            let after_removal = named_tool(
                &mut served,
                &url,
                22,
                "session_list",
                parse_json("{}").unwrap(),
            )
            .await;
            assert!(
                !listed_sessions(&after_removal)
                    .iter()
                    .any(|entry| serving_text(entry, "id") == created_id)
            );
            assert_eq!(fixture.local_invocations.load(Ordering::Relaxed), 0);
            assert_eq!(fixture.local_admissions.load(Ordering::Relaxed), 0);
            served.close().await;
        })
    });
}

#[test]
fn prepared_binding_mismatches_reach_the_session_factory_as_executor_errors() {
    owned(|context| {
        Box::pin(async move {
            let fixture = Fixture::new(&context).await;
            let baseline_subscriptions = fixture.host.subscriptions();
            assert_eq!(
                baseline_subscriptions, 1,
                "the native Host retains its backend event listener"
            );
            for field in ["home", "data", "ca"] {
                let mut composition = fixture.composition();
                assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
                match field {
                    "home" => composition.home.push("mismatch"),
                    "data" => composition.data.push("mismatch"),
                    "ca" => composition
                        .network_proxy_ca_directory
                        .as_mut()
                        .unwrap()
                        .push("mismatch"),
                    _ => unreachable!(),
                }
                let (_, factory) = composition.into_session_factory().unwrap();
                assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
                let error = factory()
                    .err()
                    .expect("mismatched prepared binding succeeded");
                assert!(
                    matches!(error, HandlerError::Executor { code: -32602, .. }),
                    "{field}: {error:?}"
                );
                assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            }
            assert_eq!(fixture.host.subscriptions(), baseline_subscriptions);
            assert_eq!(fixture.host.admission_counts(), (0, 0));
            assert!(!fixture.directory.0.join("proxy-ca").exists());
        })
    });
}
