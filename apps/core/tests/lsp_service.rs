include!("policy_fixture.rs");
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{BufRead, Write as _},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use ycoding_ai::llm::ToolResultValue;
use ycoding_core::{
    exec,
    lsp::{
        catalog,
        edit::Operation,
        ops::{self, OpError, Position},
        server::{EditApplier, EditFuture},
        service::{Options, Scope, Service},
    },
    platform::{filesystem::mutation, git},
    process::guardrails::{Guardrails, Limits, Settings},
    resources::config::{Configuration, LoadOptions, Roots},
    session::autonomy::ExecutionMode,
    tools::{
        builtin::{
            filesystem,
            lsp::{Hub, Lsp},
            write::Write,
        },
        code_mode::Cancellation,
        context::{Context, policy::LeafPolicy},
        registry::{Options as RegistryOptions, Registration, Registry},
    },
};
use ycoding_schema::{JsonValue, llm::ToolContent, parse_json, permission};

const FAKE: &str = "YCODING_FAKE_LSP";
static NEXT: AtomicU64 = AtomicU64::new(0);

macro_rules! suite {
    ($($name:ident),+ $(,)?) => {{
        let runtime = compio::runtime::Runtime::new().unwrap();
        let mut passed = 0;
        $(
            println!("test {} ...", stringify!($name));
            runtime.block_on($name());
            println!("test {} ... ok", stringify!($name));
            passed += 1;
        )+
        println!("{passed} lsp service tests passed");
    }};
}

fn main() -> ExitCode {
    if std::env::var_os(FAKE).is_some() {
        fake::serve();
        return ExitCode::SUCCESS;
    }
    suite!(
        navigation_and_symbols,
        edits_on_disk_reach_the_server,
        pushed_diagnostics_follow_the_file,
        concurrent_acquire_starts_one_process,
        crash_backs_off_then_restarts,
        cancelled_request_reaches_the_server,
        server_edits_need_a_lease,
        close_location_stops_servers,
        closing_a_retained_server_retires_its_registered_file_watch,
        missing_binary_is_reported,
        process_limit_evicts_idle_server,
        clangd_answers_when_installed,
        tool_writes_report_diagnostics_and_rename_edits_files,
        tool_denials_start_nothing_and_change_nothing,
    );
    ExitCode::SUCCESS
}

struct Project {
    root: PathBuf,
    configuration: Arc<Configuration>,
}

impl Project {
    fn new(servers: Value) -> Self {
        let base = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "ycoding-lsp-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        let root = base.join("repo");
        for directory in ["repo", "home", "temp", "global", "data", "cache", "state"] {
            fs::create_dir_all(base.join(directory)).unwrap();
        }
        fs::write(
            root.join("ycoding.json"),
            json!({ "lsp": servers }).to_string(),
        )
        .unwrap();
        let path = |name: &str| base.join(name).to_str().unwrap().to_owned();
        let configuration = Configuration::load(LoadOptions {
            directory: root.clone(),
            roots: Roots::runtime(
                &base.join("home"),
                &base.join("temp"),
                &BTreeMap::from([
                    ("XDG_CONFIG_HOME".into(), path("global")),
                    ("XDG_DATA_HOME".into(), path("data")),
                    ("XDG_CACHE_HOME".into(), path("cache")),
                    ("XDG_STATE_HOME".into(), path("state")),
                ]),
            )
            .unwrap(),
            project: true,
            file: None,
            content: None,
            env: BTreeMap::new(),
        })
        .unwrap();
        Self {
            root,
            configuration: Arc::new(configuration),
        }
    }

    fn fake() -> Self {
        Self::with_fake_servers(&["fake"])
    }

    fn with_fake_servers(ids: &[&str]) -> Self {
        let exe = std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let servers = ids
            .iter()
            .map(|id| {
                (
                    (*id).to_owned(),
                    json!({ "command": [exe], "extensions": [".fk"], "env": { FAKE: "1" } }),
                )
            })
            .collect::<serde_json::Map<_, _>>();
        Self::new(Value::Object(servers))
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn scope(&self) -> Scope {
        Scope {
            location: self.root.clone(),
            catalog: Arc::new(catalog::resolve(&self.configuration)),
            configuration: self.configuration.clone(),
            execution: ExecutionMode::FullAccess,
            restrictions: Vec::new(),
            notify: Arc::new(|| {}),
        }
    }

    async fn server(&self, service: &Service) -> Arc<ycoding_core::lsp::server::Server> {
        let scope = self.scope();
        let plan = service.plan(&scope, &self.root.join("main.fk"));
        assert!(plan.missing.is_empty(), "{:?}", plan.missing);
        service
            .acquire(&scope, &plan.candidates[0], Duration::from_secs(30))
            .await
            .unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        if let Some(base) = self.root.parent() {
            let _ = fs::remove_dir_all(base);
        }
    }
}

fn at(line: u32, column: u32) -> Position {
    Position { line, column }
}

fn files(project: &Project) {
    project.write("main.fk", "def main\nuse helper\nuse helper\n");
    project.write("lib/helper.fk", "def helper\n");
}

async fn navigation_and_symbols() {
    let project = Project::fake();
    files(&project);
    let service = Service::new(Options::default());
    let server = project.server(&service).await;
    let cancel = Cancellation::default();
    let main = project.root.join("main.fk");

    let definition = ops::navigate(&server, ops::Navigate::Definition, &main, at(2, 6), &cancel)
        .await
        .unwrap();
    assert!(
        definition.result["uri"]
            .as_str()
            .unwrap()
            .ends_with("lib/helper.fk")
    );
    assert_eq!(definition.result["range"]["start"]["line"], 0);

    let references = ops::references(&server, &main, at(2, 6), true, &cancel)
        .await
        .unwrap();
    let found = references.result.as_array().unwrap();
    assert_eq!(found.len(), 3, "{found:?}");

    let hover = ops::hover(&server, &main, at(2, 6), &cancel).await.unwrap();
    assert!(
        hover.result["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("helper")
    );

    let symbols = ops::document_symbols(&server, &main, &cancel)
        .await
        .unwrap();
    assert_eq!(symbols.result[0]["name"], "main");

    let workspace = ops::workspace_symbols(&server, "help", &cancel)
        .await
        .unwrap();
    assert_eq!(workspace.as_array().unwrap().len(), 1);

    let renamed = ops::rename(&server, &main, at(2, 6), "assist", &cancel)
        .await
        .unwrap();
    let changes = renamed.get("changes").unwrap().as_object().unwrap();
    assert_eq!(changes.len(), 2, "{changes:?}");
    service.shutdown().await;
}

async fn edits_on_disk_reach_the_server() {
    let project = Project::fake();
    files(&project);
    let service = Service::new(Options::default());
    let server = project.server(&service).await;
    let cancel = Cancellation::default();
    let main = project.root.join("main.fk");

    ops::hover(&server, &main, at(2, 6), &cancel).await.unwrap();
    assert_eq!(server.open_documents().await, 1);

    project.write(
        "main.fk",
        "def main\nuse helper\nuse helper\ndef added\nuse added\n",
    );
    let moved = ops::navigate(&server, ops::Navigate::Definition, &main, at(5, 6), &cancel)
        .await
        .unwrap();
    assert!(moved.result["uri"].as_str().unwrap().ends_with("main.fk"));
    assert_eq!(moved.result["range"]["start"]["line"], 3);
    assert_eq!(server.open_documents().await, 1);
    service.shutdown().await;
}

async fn pushed_diagnostics_follow_the_file() {
    let project = Project::fake();
    let main = project.write("main.fk", "def main\nBUG here\n");
    let service = Service::new(Options::default());
    let server = project.server(&service).await;
    let cancel = Cancellation::default();

    let broken = ops::diagnostics(&server, Some(&main), Duration::from_secs(10), &cancel)
        .await
        .unwrap();
    assert!(broken.settled);
    assert_eq!(broken.files[0].1.len(), 1, "{:?}", broken.files);
    assert_eq!(broken.files[0].1[0]["message"], "bug found");
    assert_eq!(server.diagnostic_counts()[0], 1);

    project.write("main.fk", "def main\nfine\n");
    let fixed = ops::diagnostics(&server, Some(&main), Duration::from_secs(10), &cancel)
        .await
        .unwrap();
    assert!(fixed.settled);
    assert!(fixed.files[0].1.is_empty(), "{:?}", fixed.files);
    service.shutdown().await;
}

async fn concurrent_acquire_starts_one_process() {
    let project = Project::fake();
    files(&project);
    let service = Service::new(Options::default());
    let scope = project.scope();
    let plan = service.plan(&scope, &project.root.join("main.fk"));
    let candidate = &plan.candidates[0];
    let servers = futures_util::future::join_all(
        (0..8).map(|_| service.acquire(&scope, candidate, Duration::from_secs(30))),
    )
    .await
    .into_iter()
    .map(Result::unwrap)
    .collect::<Vec<_>>();
    assert!(
        servers
            .iter()
            .all(|server| Arc::ptr_eq(server, &servers[0]))
    );
    assert_eq!(service.server_count(), 1);
    assert_eq!(fs::read_dir(project.root.join("pids")).unwrap().count(), 1);
    drop(servers);
    service.shutdown().await;
}

async fn crash_backs_off_then_restarts() {
    let project = Project::fake();
    project.write("main.fk", "def main\ncrash\n");
    let service = Service::new(Options::default());
    let server = project.server(&service).await;
    let first = server.pid;
    let cancel = Cancellation::default();
    let main = project.root.join("main.fk");

    let crashed = ops::hover(&server, &main, at(2, 2), &cancel).await;
    assert!(matches!(crashed, Err(OpError::Rpc(_))), "{crashed:?}");
    for _ in 0..100 {
        if !server.is_alive() {
            break;
        }
        exec::sleep(Duration::from_millis(50)).await;
    }
    assert!(!server.is_alive());
    drop(server);

    let scope = project.scope();
    let plan = service.plan(&scope, &main);
    let early = service
        .acquire(&scope, &plan.candidates[0], Duration::from_secs(5))
        .await;
    assert!(early.is_err(), "restart is delayed by the crash backoff");

    exec::sleep(Duration::from_millis(1200)).await;
    let again = service
        .acquire(&scope, &plan.candidates[0], Duration::from_secs(30))
        .await
        .unwrap();
    assert_ne!(again.pid, first);
    assert!(again.is_alive());
    service.shutdown().await;
}

async fn cancelled_request_reaches_the_server() {
    let project = Project::fake();
    let main = project.write("main.fk", "def main\nslow\n");
    let service = Service::new(Options::default());
    let server = project.server(&service).await;
    let cancel = Cancellation::default();
    let trigger = cancel.clone();
    let canceller = exec::spawn(async move {
        exec::sleep(Duration::from_millis(400)).await;
        trigger.cancel();
    });
    let outcome = ops::hover(&server, &main, at(2, 2), &cancel).await;
    canceller.await.unwrap();
    assert!(
        matches!(&outcome, Err(OpError::Rpc(error)) if error.to_string().contains("cancelled")),
        "{outcome:?}"
    );
    let log = project.root.join("cancelled.log");
    for _ in 0..100 {
        if log.exists() {
            break;
        }
        exec::sleep(Duration::from_millis(50)).await;
    }
    assert!(log.exists(), "the server saw $/cancelRequest");
    service.shutdown().await;
}

struct Recorder(Mutex<Vec<Operation>>);

impl EditApplier for Recorder {
    fn apply(&self, operations: Vec<Operation>) -> EditFuture<'_> {
        Box::pin(async move {
            self.0.lock().unwrap().extend(operations);
            Ok(())
        })
    }
}

async fn server_edits_need_a_lease() {
    let project = Project::fake();
    let main = project.write("main.fk", "def main\n");
    let service = Service::new(Options::default());
    let server = project.server(&service).await;
    let cancel = Cancellation::default();
    let command = json!({ "command": "fake.apply" });

    let refused = ops::execute_command(&server, &command, &cancel)
        .await
        .unwrap();
    assert_eq!(refused["applied"], false, "no applier is leased");

    let recorder = Arc::new(Recorder(Mutex::default()));
    let lease = server.lease(recorder.clone()).await;
    let applied = ops::execute_command(&server, &command, &cancel)
        .await
        .unwrap();
    drop(lease);
    assert_eq!(applied["applied"], true);
    {
        let operations = recorder.0.lock().unwrap();
        assert!(
            matches!(operations.as_slice(), [Operation::Edits { path, .. }] if path == &main),
            "{operations:?}"
        );
    }

    let unknown = ops::execute_command(&server, &json!({ "command": "nope" }), &cancel).await;
    assert!(matches!(unknown, Err(OpError::Document(_))));
    service.shutdown().await;
}

async fn close_location_stops_servers() {
    let project = Project::fake();
    files(&project);
    let service = Service::new(Options::default());
    let server = project.server(&service).await;
    let first = server.pid;
    assert_eq!(service.running(&project.root).len(), 1);
    service.close_location(&project.root).await;
    assert!(!server.is_alive());
    assert_eq!(service.server_count(), 0);
    assert!(service.running(&project.root).is_empty());
    drop(server);

    let again = project.server(&service).await;
    assert_ne!(again.pid, first);
    service.shutdown().await;
}

async fn closing_a_retained_server_retires_its_registered_file_watch() {
    let project = Project::fake();
    files(&project);
    project.write("register-watch", "");
    let watcher = Arc::new(ycoding_core::platform::filesystem::watcher::Service::new(
        true,
    ));
    let service = Service::new(Options {
        watcher: Some(watcher.clone()),
        ..Options::default()
    });
    let server = project.server(&service).await;
    let active = |count| {
        let watcher = watcher.clone();
        async move {
            exec::timeout(Duration::from_secs(5), async {
                while watcher.active_count().unwrap() != count {
                    exec::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "expected {count} registered watches, found {}",
                    watcher.active_count().unwrap()
                )
            });
        }
    };
    active(1).await;
    service.close_location(&project.root).await;
    active(0).await;
    assert!(!server.is_alive());
}

async fn missing_binary_is_reported() {
    let project = Project::new(json!({
        "ghost": { "command": ["ycoding-lsp-test-binary-that-does-not-exist"], "extensions": [".zz"] }
    }));
    let service = Service::new(Options::default());
    let plan = service.plan(&project.scope(), &project.root.join("file.zz"));
    assert!(plan.candidates.is_empty());
    assert_eq!(plan.missing.len(), 1);
    assert_eq!(plan.missing[0].0, "ghost");
}

async fn process_limit_evicts_idle_server() {
    let project = Project::with_fake_servers(&["alpha", "beta"]);
    files(&project);
    let service = Service::new(Options {
        max_servers: 1,
        watcher: None,
    });
    let scope = project.scope();
    let plan = service.plan(&scope, &project.root.join("main.fk"));
    assert_eq!(plan.candidates.len(), 2);
    let first = service
        .acquire(&scope, &plan.candidates[0], Duration::from_secs(30))
        .await
        .unwrap();
    let observer = Arc::downgrade(&first);
    drop(first);
    let second = service
        .acquire(&scope, &plan.candidates[1], Duration::from_secs(30))
        .await
        .unwrap();
    for _ in 0..100 {
        if observer.upgrade().is_none_or(|server| !server.is_alive()) {
            break;
        }
        exec::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        observer.upgrade().is_none_or(|server| !server.is_alive()),
        "the idle server was evicted"
    );
    assert!(second.is_alive());
    assert_eq!(service.server_count(), 1);
    drop(second);
    service.shutdown().await;
}

async fn clangd_answers_when_installed() {
    let project = Project::new(json!({}));
    let source = project.write(
        "main.c",
        "int add(int a, int b) { return a + b; }\nint main(void) { return add(1, 2) + missing(); }\n",
    );
    let service = Service::new(Options::default());
    let scope = project.scope();
    let plan = service.plan(&scope, &source);
    let Some(candidate) = plan
        .candidates
        .iter()
        .find(|candidate| candidate.id() == "clangd")
    else {
        println!("  clangd is not installed; skipped");
        return;
    };
    let server = service
        .acquire(&scope, candidate, Duration::from_secs(60))
        .await
        .unwrap();
    let cancel = Cancellation::default();

    let symbols = ops::document_symbols(&server, &source, &cancel)
        .await
        .unwrap();
    let names = symbols
        .result
        .as_array()
        .unwrap()
        .iter()
        .map(|symbol| symbol["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(
        names.contains(&"add".to_owned()) && names.contains(&"main".to_owned()),
        "{names:?}"
    );

    let definition = ops::navigate(
        &server,
        ops::Navigate::Definition,
        &source,
        at(2, 33),
        &cancel,
    )
    .await
    .unwrap();
    let location = definition
        .result
        .as_array()
        .map(|items| items[0].clone())
        .unwrap_or(definition.result);
    assert_eq!(location["range"]["start"]["line"], 0, "{location:?}");

    let diagnosed = ops::diagnostics(&server, Some(&source), Duration::from_secs(30), &cancel)
        .await
        .unwrap();
    let messages = diagnosed.files[0]
        .1
        .iter()
        .map(|item| item["message"].as_str().unwrap_or("").to_owned())
        .collect::<Vec<_>>();
    assert!(
        messages.iter().any(|message| message.contains("missing")),
        "{messages:?}"
    );
    drop(server);
    service.shutdown().await;
}

struct Tools {
    fixture: Fixture,
    project: Project,
    service: Arc<Service>,
    registry: Registry,
    _scope: Registration,
}

impl Tools {
    fn new() -> Self {
        let fixture = Fixture::default();
        fixture.session("ses_lsp", None, 2, false, None);
        fixture.rules.lock().unwrap().push(permission::Rule {
            action: "*".into(),
            resource: "*".into(),
            effect: permission::Effect("allow".into()),
        });
        let project = Project::fake();
        files(&project);
        let policy = Arc::new(LeafPolicy {
            permissions: fixture.permissions(),
            guardrails: Guardrails::new(
                fixture.authority(),
                Settings {
                    workdir: project.root.to_string_lossy().as_ref().into(),
                    custom: Arc::new(Vec::new),
                    enabled: true,
                    limits: Limits::default(),
                },
                fixture.publisher(),
            ),
        });
        let paths = Arc::new(filesystem::Paths {
            directory: project.root.clone(),
            data: project.root.join("data"),
            git: Arc::new(git::Service::new(1024 * 1024)),
        });
        let files = Arc::new(mutation::Service::default());
        let service = Service::new(Options::default());
        let hub = Arc::new(Hub {
            service: service.clone(),
            catalog: Arc::new(catalog::resolve(&project.configuration)),
            configuration: project.configuration.clone(),
            paths: paths.clone(),
            files: files.clone(),
            policy: policy.clone(),
            execution: Arc::new(|_| ExecutionMode::FullAccess),
            notify: Arc::new(|| {}),
            reported: Default::default(),
        });
        let registry = Registry::new(
            Arc::new(ycoding_core::resources::tool_output_store::Store::new(
                &Roots::development(&project.root).unwrap(),
            )),
            None,
            Default::default(),
            Arc::new(|left, right| left.cmp(right)),
        );
        let scope = registry
            .register(
                vec![
                    (
                        "write".into(),
                        Arc::new(Write {
                            lsp: Some(hub.clone()),
                            paths,
                            files,
                            policy,
                        }),
                    ),
                    ("lsp".into(), Arc::new(Lsp { hub })),
                ],
                RegistryOptions::direct(),
            )
            .unwrap();
        Self {
            fixture,
            project,
            service,
            registry,
            _scope: scope,
        }
    }

    async fn call(&self, tool: &str, input: &str) -> (bool, String) {
        let context = Context::new("ses_lsp", "test", "msg_lsp", "call_lsp").unwrap();
        let output = self
            .registry
            .materialize(&[])
            .invoke(tool, parse_json(input).unwrap(), context)
            .await
            .unwrap();
        match output.result {
            ToolResultValue::Text(JsonValue::String(text)) => (true, text.to_utf8().unwrap()),
            ToolResultValue::Error(JsonValue::String(text)) => (false, text.to_utf8().unwrap()),
            ToolResultValue::Content(items) => (
                true,
                items
                    .iter()
                    .filter_map(|item| match item {
                        ToolContent::Text(text) => text.text.to_utf8().ok(),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            other => panic!("unexpected result {other:?}"),
        }
    }
}

async fn tool_writes_report_diagnostics_and_rename_edits_files() {
    let tools = Tools::new();
    let (ok, text) = tools
        .call(
            "write",
            r#"{"path":"broken.fk","content":"def broken\nBUG here\n"}"#,
        )
        .await;
    assert!(ok, "{text}");
    assert!(
        text.contains("Created file successfully: broken.fk"),
        "{text}"
    );
    assert!(
        text.contains("bug found"),
        "write feedback carries the diagnostic: {text}"
    );

    let (ok, text) = tools
        .call(
            "write",
            r#"{"path":"broken.fk","content":"def broken\nfine\n"}"#,
        )
        .await;
    assert!(ok && !text.contains("bug found"), "{text}");

    let (ok, text) = tools
        .call(
            "lsp",
            r#"{"action":"rename","path":"main.fk","line":2,"column":6,"new_name":"assist","dry_run":true}"#,
        )
        .await;
    assert!(ok, "{text}");
    assert!(
        fs::read_to_string(tools.project.root.join("main.fk"))
            .unwrap()
            .contains("helper"),
        "a dry run writes nothing"
    );

    let (ok, text) = tools
        .call(
            "lsp",
            r#"{"action":"rename","path":"main.fk","line":2,"column":6,"new_name":"assist"}"#,
        )
        .await;
    assert!(ok, "{text}");
    assert_eq!(
        fs::read_to_string(tools.project.root.join("main.fk")).unwrap(),
        "def main\nuse assist\nuse assist\n"
    );
    assert_eq!(
        fs::read_to_string(tools.project.root.join("lib/helper.fk")).unwrap(),
        "def assist\n"
    );

    let (ok, text) = tools.call("lsp", r#"{"action":"status"}"#).await;
    assert!(ok && text.contains("fake"), "{text}");
    tools.service.shutdown().await;
}

async fn tool_denials_start_nothing_and_change_nothing() {
    let tools = Tools::new();
    tools.fixture.rules.lock().unwrap().push(permission::Rule {
        action: "lsp_server".into(),
        resource: "*".into(),
        effect: permission::Effect("deny".into()),
    });
    let (_, text) = tools
        .call(
            "lsp",
            r#"{"action":"hover","path":"main.fk","line":2,"column":6}"#,
        )
        .await;
    assert!(
        !tools.project.root.join("pids").exists(),
        "the denied server never started: {text}"
    );
    assert_eq!(tools.service.server_count(), 0);

    tools.fixture.rules.lock().unwrap().pop();
    tools.fixture.rules.lock().unwrap().push(permission::Rule {
        action: "edit".into(),
        resource: "*".into(),
        effect: permission::Effect("deny".into()),
    });
    let (ok, text) = tools
        .call(
            "lsp",
            r#"{"action":"rename","path":"main.fk","line":2,"column":6,"new_name":"assist"}"#,
        )
        .await;
    assert!(!ok, "{text}");
    assert_eq!(
        fs::read_to_string(tools.project.root.join("main.fk")).unwrap(),
        "def main\nuse helper\nuse helper\n"
    );
    assert_eq!(
        fs::read_to_string(tools.project.root.join("lib/helper.fk")).unwrap(),
        "def helper\n"
    );
    tools.service.shutdown().await;
}

mod fake {
    use super::*;

    struct State {
        root: PathBuf,
        open: HashMap<String, String>,
        slow: Option<Value>,
        apply: Option<Value>,
    }

    fn read_frame(input: &mut impl BufRead) -> Option<Value> {
        let mut length = None;
        loop {
            let mut line = String::new();
            if input.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = value.parse::<usize>().ok();
            }
        }
        let mut body = vec![0; length?];
        input.read_exact(&mut body).ok()?;
        serde_json::from_slice(&body).ok()
    }

    fn send(message: Value) {
        let body = message.to_string();
        let mut out = std::io::stdout().lock();
        write!(out, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        out.flush().unwrap();
    }

    fn reply(id: &Value, result: Value) {
        send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn uri(path: &Path) -> String {
        let text = path.to_string_lossy().replace('\\', "/");
        if text.starts_with('/') {
            format!("file://{text}")
        } else {
            format!("file:///{text}")
        }
    }

    fn path_of(uri: &str) -> PathBuf {
        let text = uri.strip_prefix("file://").unwrap_or(uri);
        let bytes = text.as_bytes();
        let text = if bytes.len() > 2 && bytes[0] == b'/' && bytes[2] == b':' {
            &text[1..]
        } else {
            text
        };
        PathBuf::from(text)
    }

    fn walk(directory: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "fk") {
                out.push(path);
            }
        }
    }

    impl State {
        fn documents(&self) -> Vec<(String, String)> {
            let mut paths = Vec::new();
            walk(&self.root, &mut paths);
            paths.sort();
            paths
                .into_iter()
                .map(|path| {
                    let key = uri(&path);
                    let text = self
                        .open
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| fs::read_to_string(&path).unwrap_or_default());
                    (key, text)
                })
                .collect()
        }

        fn text(&self, key: &str) -> String {
            self.open
                .get(key)
                .cloned()
                .unwrap_or_else(|| fs::read_to_string(path_of(key)).unwrap_or_default())
        }
    }

    fn is_word(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || byte == b'_'
    }

    fn word_at(text: &str, line: usize, column: usize) -> Option<String> {
        let line = text.lines().nth(line)?.as_bytes();
        if column > line.len() {
            return None;
        }
        let mut start = column;
        while start > 0 && is_word(line[start - 1]) {
            start -= 1;
        }
        let mut end = column;
        while end < line.len() && is_word(line[end]) {
            end += 1;
        }
        (start < end).then(|| String::from_utf8_lossy(&line[start..end]).into_owned())
    }

    fn occurrences(text: &str, word: &str) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        for (number, line) in text.lines().enumerate() {
            let bytes = line.as_bytes();
            let mut from = 0;
            while let Some(offset) = line[from..].find(word) {
                let start = from + offset;
                let end = start + word.len();
                let before = start == 0 || !is_word(bytes[start - 1]);
                let after = end >= bytes.len() || !is_word(bytes[end]);
                if before && after {
                    found.push((number, start));
                }
                from = end;
            }
        }
        found
    }

    fn range(line: usize, start: usize, length: usize) -> Value {
        json!({
            "start": { "line": line, "character": start },
            "end": { "line": line, "character": start + length }
        })
    }

    fn definitions(text: &str) -> Vec<(usize, usize, String)> {
        text.lines()
            .enumerate()
            .filter_map(|(number, line)| {
                let name = line.strip_prefix("def ")?.trim();
                Some((number, 4, name.to_owned()))
            })
            .collect()
    }

    fn diagnose(state: &State, key: &str, version: Value) {
        let text = state.text(key);
        let items = occurrences(&text, "BUG")
            .into_iter()
            .map(|(line, start)| {
                json!({ "range": range(line, start, 3), "severity": 1, "message": "bug found", "source": "fake" })
            })
            .collect::<Vec<_>>();
        send(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": { "uri": key, "version": version, "diagnostics": items }
        }));
    }

    pub fn serve() {
        let stdin = std::io::stdin();
        let mut input = stdin.lock();
        let mut state = State {
            root: PathBuf::new(),
            open: HashMap::new(),
            slow: None,
            apply: None,
        };
        while let Some(message) = read_frame(&mut input) {
            let method = message.get("method").and_then(Value::as_str).unwrap_or("");
            let id = message.get("id").cloned();
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            match (method, id) {
                ("initialize", Some(id)) => {
                    state.root = params["rootUri"]
                        .as_str()
                        .map(path_of)
                        .or_else(|| params["workspaceFolders"][0]["uri"].as_str().map(path_of))
                        .unwrap_or_default();
                    let pids = state.root.join("pids");
                    fs::create_dir_all(&pids).unwrap();
                    fs::write(pids.join(std::process::id().to_string()), "").unwrap();
                    reply(
                        &id,
                        json!({
                            "capabilities": {
                                "textDocumentSync": { "openClose": true, "change": 1 },
                                "definitionProvider": true,
                                "referencesProvider": true,
                                "hoverProvider": true,
                                "documentSymbolProvider": true,
                                "workspaceSymbolProvider": true,
                                "renameProvider": true,
                                "executeCommandProvider": { "commands": ["fake.apply"] }
                            },
                            "serverInfo": { "name": "fake-lsp" }
                        }),
                    );
                }
                ("initialized", None) if state.root.join("register-watch").is_file() => {
                    send(
                        json!({"jsonrpc":"2.0", "id":"watch", "method":"client/registerCapability",
                        "params":{"registrations":[{"id":"watch","method":"workspace/didChangeWatchedFiles",
                            "registerOptions":{"watchers":[{"globPattern":"**/*.fk"}]}}]}}),
                    );
                }
                ("initialized", None) => {}
                ("textDocument/didOpen", None) => {
                    let key = params["textDocument"]["uri"].as_str().unwrap().to_owned();
                    let version = params["textDocument"]["version"].clone();
                    state.open.insert(
                        key.clone(),
                        params["textDocument"]["text"].as_str().unwrap().to_owned(),
                    );
                    diagnose(&state, &key, version);
                }
                ("textDocument/didChange", None) => {
                    let key = params["textDocument"]["uri"].as_str().unwrap().to_owned();
                    let version = params["textDocument"]["version"].clone();
                    let text = params["contentChanges"][0]["text"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                    state.open.insert(key.clone(), text);
                    diagnose(&state, &key, version);
                }
                ("textDocument/didClose", None) => {
                    state
                        .open
                        .remove(params["textDocument"]["uri"].as_str().unwrap());
                }
                ("textDocument/definition", Some(id)) => {
                    let key = params["textDocument"]["uri"].as_str().unwrap();
                    let line = params["position"]["line"].as_u64().unwrap() as usize;
                    let column = params["position"]["character"].as_u64().unwrap() as usize;
                    let word = word_at(&state.text(key), line, column);
                    let hit = word.and_then(|word| {
                        state.documents().into_iter().find_map(|(uri, text)| {
                            definitions(&text)
                                .into_iter()
                                .find(|(_, _, name)| *name == word)
                                .map(|(line, start, name)| json!({ "uri": uri, "range": range(line, start, name.len()) }))
                        })
                    });
                    reply(&id, hit.unwrap_or(Value::Null));
                }
                ("textDocument/references", Some(id)) => {
                    let key = params["textDocument"]["uri"].as_str().unwrap();
                    let line = params["position"]["line"].as_u64().unwrap() as usize;
                    let column = params["position"]["character"].as_u64().unwrap() as usize;
                    let word = word_at(&state.text(key), line, column).unwrap_or_default();
                    let hits = state
                        .documents()
                        .into_iter()
                        .flat_map(|(uri, text)| {
                            occurrences(&text, &word)
                                .into_iter()
                                .map(|(line, start)| json!({ "uri": uri, "range": range(line, start, word.len()) }))
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>();
                    reply(&id, Value::Array(hits));
                }
                ("textDocument/hover", Some(id)) => {
                    let key = params["textDocument"]["uri"].as_str().unwrap();
                    let line = params["position"]["line"].as_u64().unwrap() as usize;
                    let column = params["position"]["character"].as_u64().unwrap() as usize;
                    let word = word_at(&state.text(key), line, column).unwrap_or_default();
                    match word.as_str() {
                        "crash" => std::process::exit(3),
                        "slow" => state.slow = Some(id),
                        _ => reply(
                            &id,
                            json!({ "contents": { "kind": "markdown", "value": format!("`{word}` symbol") } }),
                        ),
                    }
                }
                ("$/cancelRequest", None) => {
                    if state.slow.as_ref() == Some(&params["id"]) {
                        fs::write(state.root.join("cancelled.log"), "cancelled").unwrap();
                        let id = state.slow.take().unwrap();
                        send(json!({
                            "jsonrpc": "2.0", "id": id,
                            "error": { "code": -32800, "message": "cancelled" }
                        }));
                    }
                }
                ("textDocument/documentSymbol", Some(id)) => {
                    let key = params["textDocument"]["uri"].as_str().unwrap();
                    let symbols = definitions(&state.text(key))
                        .into_iter()
                        .map(|(line, start, name)| {
                            json!({
                                "name": name, "kind": 12,
                                "range": range(line, 0, start + name.len()),
                                "selectionRange": range(line, start, name.len())
                            })
                        })
                        .collect::<Vec<_>>();
                    reply(&id, Value::Array(symbols));
                }
                ("workspace/symbol", Some(id)) => {
                    let query = params["query"].as_str().unwrap_or("").to_lowercase();
                    let symbols = state
                        .documents()
                        .into_iter()
                        .flat_map(|(uri, text)| {
                            definitions(&text)
                                .into_iter()
                                .filter(|(_, _, name)| name.to_lowercase().contains(&query))
                                .map(|(line, start, name)| {
                                    json!({
                                        "name": name, "kind": 12,
                                        "location": { "uri": uri, "range": range(line, start, name.len()) }
                                    })
                                })
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>();
                    reply(&id, Value::Array(symbols));
                }
                ("textDocument/rename", Some(id)) => {
                    let key = params["textDocument"]["uri"].as_str().unwrap();
                    let line = params["position"]["line"].as_u64().unwrap() as usize;
                    let column = params["position"]["character"].as_u64().unwrap() as usize;
                    let word = word_at(&state.text(key), line, column).unwrap_or_default();
                    let name = params["newName"].as_str().unwrap_or("").to_owned();
                    let mut changes = serde_json::Map::new();
                    for (uri, text) in state.documents() {
                        let edits = occurrences(&text, &word)
                            .into_iter()
                            .map(|(line, start)| json!({ "range": range(line, start, word.len()), "newText": name }))
                            .collect::<Vec<_>>();
                        if !edits.is_empty() {
                            changes.insert(uri, Value::Array(edits));
                        }
                    }
                    reply(&id, json!({ "changes": changes }));
                }
                ("workspace/executeCommand", Some(id)) => {
                    let target = state
                        .documents()
                        .into_iter()
                        .next()
                        .map(|(uri, _)| uri)
                        .unwrap();
                    state.apply = Some(id);
                    send(json!({
                        "jsonrpc": "2.0", "id": 9001, "method": "workspace/applyEdit",
                        "params": { "edit": { "changes": { target: [
                            { "range": range(0, 0, 0), "newText": "// " }
                        ] } } }
                    }));
                }
                ("", Some(response)) if response == json!(9001) => {
                    let applied = message["result"]["applied"].as_bool().unwrap_or(false);
                    if let Some(id) = state.apply.take() {
                        reply(&id, json!({ "applied": applied }));
                    }
                }
                ("shutdown", Some(id)) => reply(&id, Value::Null),
                ("exit", None) => std::process::exit(0),
                (_, Some(id)) => send(json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32601, "message": format!("unsupported method {method}") }
                })),
                _ => {}
            }
        }
    }
}
