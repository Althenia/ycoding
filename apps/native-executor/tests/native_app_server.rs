mod child_output {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/child_output/mod.rs"
    ));
}

#[path = "../../runtime/tests/support/production_owner.rs"]
mod production_owner;
#[path = "../../runtime/tests/support/mod.rs"]
mod support;

use compio::{
    BufResult,
    buf::{IoBuf, IoBufMut},
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, compat::AsyncReadStream},
    runtime::JoinHandle,
    time::timeout,
};
use futures_util::AsyncBufReadExt;
use native_executor::{Runtime, native::Native, server::serve};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    path::PathBuf,
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use support::{record, services, start, world};
use ycoding_core::{
    resources::{catalog::models_dev, config},
    ycoding_schema::{LosslessString, ObjectEncoder, parse_json, session::Id, session_pending},
    ycoding_store::{
        Metadata, Options, Store, native, project,
        session::{self, MessageTable, SessionTable},
    },
};
use ycoding_runtime::{Core, LocalAuth, Production, Server, Services, standard};

const PASSWORD: &str = "native-app-server-fixture";
const RPC_TIMEOUT: Duration = Duration::from_secs(15);
const HISTORY: &str = "ses_native_app_history";
const TURN_SESSION: &str = "ses_native_app_turn";
const WORKSPACE: &str = "/project";
const RUNNER_WORKSPACE: &str = "/project/team";

struct Registration(PathBuf);

impl Drop for Registration {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct RuntimeFixture {
    server: Server,
    registration: Registration,
}

impl RuntimeFixture {
    async fn start(label: &str) -> Self {
        let mut services = services(LocalAuth::with_password(PASSWORD), true);
        let core = services.core.as_mut().unwrap();
        let configuration = core.global_configuration.clone().unwrap();
        core.configuration = Some(Arc::new(move |_| Ok(configuration.clone())));
        Self::start_with(label, services, &world().global_config).await
    }

    async fn start_with(label: &str, config: Services, home: &std::path::Path) -> Self {
        let identity = config.identity.clone();
        let server = start(config, standard().unwrap()).await;
        let path = home.join(format!("native-app-{label}.json"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).unwrap();
        let registration = Registration(path);
        serde_json::to_writer(
            file,
            &json!({
                "id":identity.source_epoch,
                "version":identity.version,
                "pid":identity.pid,
                "url":format!("http://{}", server.address()),
                "password":PASSWORD,
            }),
        )
        .unwrap();
        Self {
            server,
            registration,
        }
    }

    async fn open(&self, workspace: &str) -> AppPeer {
        let workspace = PathBuf::from(workspace);
        let home = self.registration.0.parent().unwrap().to_owned();
        let expected_home = home.clone();
        let native = Arc::new(Native::new(self.registration.0.clone(), workspace.clone()));
        let ((read, write), (input, output)) = duplex();
        let task =
            compio::runtime::spawn(
                async move { serve(input, output, native, &workspace, home).await },
            );
        let mut peer = AppPeer {
            input: Box::pin(AsyncReadStream::new(read)),
            output: write,
            task,
            next: 1,
            notices: Vec::new(),
        };
        let result = peer
            .call(
                "initialize",
                json!({"clientInfo":{"name":"offline-fixture","version":"1"}}),
            )
            .await;
        assert!(
            result["userAgent"]
                .as_str()
                .unwrap()
                .starts_with("ycoding-native-executor/")
        );
        assert_eq!(result["codexHome"], json!(expected_home));
        assert_eq!(result["platformFamily"], std::env::consts::FAMILY);
        assert_eq!(result["platformOs"], std::env::consts::OS);
        peer.send(json!({"method":"initialized"})).await;
        peer
    }

    async fn shutdown(self) {
        self.server.shutdown().await.unwrap();
    }
}

struct ChannelReader {
    rx: Pin<Box<async_channel::Receiver<Vec<u8>>>>,
    pending: Vec<u8>,
    offset: usize,
}

impl AsyncRead for ChannelReader {
    async fn read<B: IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        while self.offset >= self.pending.len() {
            match self.rx.recv().await {
                Ok(chunk) => {
                    self.pending = chunk;
                    self.offset = 0;
                }
                Err(_) => return BufResult(Ok(0), buf),
            }
        }
        let mut slice = &self.pending[self.offset..];
        let res = slice.read(buf).await;
        if let Ok(n) = res.0 {
            self.offset += n;
        }
        res
    }
}

struct ChannelWriter {
    tx: Option<async_channel::Sender<Vec<u8>>>,
}

impl AsyncWrite for ChannelWriter {
    async fn write<T: IoBuf>(&mut self, buf: T) -> BufResult<usize, T> {
        let slice = buf.as_init();
        if slice.is_empty() {
            return BufResult(Ok(0), buf);
        }
        let Some(tx) = &self.tx else {
            return BufResult(
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "channel writer closed",
                )),
                buf,
            );
        };
        let len = slice.len();
        match tx.send(slice.to_vec()).await {
            Ok(()) => BufResult(Ok(len), buf),
            Err(_) => BufResult(
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "channel reader dropped",
                )),
                buf,
            ),
        }
    }

    async fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    async fn shutdown(&mut self) -> std::io::Result<()> {
        self.tx = None;
        Ok(())
    }
}

fn duplex() -> (
    (ChannelReader, ChannelWriter),
    (ChannelReader, ChannelWriter),
) {
    let (c2s_tx, c2s_rx) = async_channel::bounded(64);
    let (s2c_tx, s2c_rx) = async_channel::bounded(64);
    (
        (
            ChannelReader {
                rx: Box::pin(s2c_rx),
                pending: Vec::new(),
                offset: 0,
            },
            ChannelWriter { tx: Some(c2s_tx) },
        ),
        (
            ChannelReader {
                rx: Box::pin(c2s_rx),
                pending: Vec::new(),
                offset: 0,
            },
            ChannelWriter { tx: Some(s2c_tx) },
        ),
    )
}

struct AppPeer {
    input: Pin<Box<AsyncReadStream<ChannelReader>>>,
    output: ChannelWriter,
    task: JoinHandle<std::io::Result<()>>,
    next: u64,
    notices: Vec<Value>,
}

impl AppPeer {
    async fn send(&mut self, request: Value) {
        let mut bytes = serde_json::to_vec(&request).unwrap();
        bytes.push(b'\n');
        timeout(RPC_TIMEOUT, async { self.output.write_all(bytes).await.0 })
            .await
            .unwrap()
            .unwrap_or_else(|error| panic!("Could not send {}: {error}", request["method"]));
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.begin(method, params).await;
        self.response(id, method).await
    }

    async fn begin(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next;
        self.next += 1;
        self.send(json!({"id":id,"method":method,"params":params}))
            .await;
        id
    }

    async fn response(&mut self, id: u64, method: &str) -> Value {
        timeout(RPC_TIMEOUT, async {
            loop {
                let frame = self.frame(method).await;
                if frame.get("id").is_some() && frame.get("method").is_none() {
                    assert_eq!(frame["id"], id, "unexpected response to {method}: {frame}");
                    return frame;
                }
                self.notices.push(frame);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {method}"))
    }

    async fn frame(&mut self, waiting_for: &str) -> Value {
        let mut line = String::new();
        assert_ne!(
            self.input.read_line(&mut line).await.unwrap(),
            0,
            "EOF waiting for {waiting_for}"
        );
        let frame: Value = serde_json::from_str(&line).unwrap();
        if frame.get("id").is_none() {
            assert!(frame["method"].is_string(), "invalid notification: {frame}");
            assert_ne!(
                frame["method"], "warning",
                "adapter warning while waiting for {waiting_for}: {frame}"
            );
        }
        frame
    }

    async fn notification(&mut self, method: &str) -> Value {
        if let Some(index) = self
            .notices
            .iter()
            .position(|frame| frame["method"] == method)
        {
            return self.notices.remove(index);
        }
        timeout(RPC_TIMEOUT, async {
            loop {
                let frame = self.frame(method).await;
                assert!(
                    frame.get("id").is_none(),
                    "unexpected frame waiting for {method}: {frame}"
                );
                if frame["method"] == method {
                    return frame;
                }
                self.notices.push(frame);
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "timed out waiting for {method}; observed {:?}",
                self.notices
            )
        })
    }

    async fn server_request(&mut self, method: &str) -> Value {
        if let Some(index) = self
            .notices
            .iter()
            .position(|frame| frame["method"] == method)
        {
            return self.notices.remove(index);
        }
        timeout(RPC_TIMEOUT, async {
            loop {
                let frame = self.frame(method).await;
                if frame["method"] == method {
                    assert!(frame["id"].is_string(), "{frame}");
                    return frame;
                }
                assert!(frame.get("method").is_some(), "{frame}");
                self.notices.push(frame);
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "timed out waiting for {method}; observed {:?}",
                self.notices
            )
        })
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let mut response = self.request(method, params).await;
        assert!(response["error"].is_null(), "{method} failed: {response}");
        assert!(
            response["result"].is_object(),
            "{method} returned no result: {response}"
        );
        response["result"].take()
    }

    async fn close(mut self) {
        self.output.shutdown().await.unwrap();
        timeout(RPC_TIMEOUT, self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

fn fixture_row(id: &str, directory: &str) -> session::Session {
    let mut row = record(id);
    row.directory = directory.into();
    row.model = Some(
        session::Document::new(
            parse_json(r#"{"providerID":"openai","id":"fixture-model"}"#).unwrap(),
        )
        .unwrap(),
    );
    row
}

async fn seed_history() {
    world().store.submit(|tx| {
        SessionTable::insert(tx, &fixture_row(HISTORY, WORKSPACE))?;
        for seq in 1..=103 {
            let (kind, body) = match seq {
                1 => ("user", json!({"text":"Oldest fixture question","time":{"created":1,"consumed":1}})),
                2 => ("assistant", json!({
                    "agent":"build","model":{"providerID":"openai","id":"fixture-model"},
                    "time":{"created":2,"completed":2},"finish":"stop",
                    "content":[
                        {"type":"text","text":"Oldest fixture answer","phase":"final_answer"},
                        {"type":"tool","id":"call_read_fixture","name":"read","executed":true,
                         "time":{"created":2,"ran":2,"completed":2},
                         "state":{"status":"completed","input":{"path":"fixture.txt"},
                           "content":[{"type":"text","text":"fixture data"}],"structured":{"count":1}}}
                    ]
                })),
                103 => ("user", json!({"text":"Newest fixture question","time":{"created":103,"consumed":103}})),
                _ => ("synthetic", json!({"text":"fixture context","time":{"created":seq}})),
            };
            MessageTable::insert(tx, &session::Message {
                id: format!("msg_native_history_{seq}").into(),
                session_id: HISTORY.into(),
                type_: kind.into(),
                seq,
                time_created: seq,
                time_updated: seq,
                data: parse_json(&body.to_string()).unwrap(),
            })?;
        }
        session::reserve_sequence(tx, &HISTORY.into(), 103)?;
        Ok(())
    }).unwrap().await.unwrap();
}

fn assert_thread_info(thread: &Value, id: &str, directory: &str) {
    assert_eq!(thread["id"], id);
    assert_eq!(thread["cwd"], directory);
    assert_eq!(thread["name"], format!("Title of {id}"));
}

fn assert_conversation(thread: &Value) {
    assert_thread_info(thread, HISTORY, WORKSPACE);
    let items = thread["turns"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|turn| turn["items"].as_array().unwrap())
        .collect::<Vec<_>>();
    let messages = items
        .iter()
        .filter(|item| item["type"] == "userMessage")
        .map(|item| item["content"][0]["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        messages,
        ["Oldest fixture question", "Newest fixture question"]
    );
    assert!(items.iter().any(|item| item["type"] == "agentMessage"
        && item["text"] == "Oldest fixture answer"
        && item["phase"] == "final_answer"));
    let tool = items
        .iter()
        .find(|item| item["type"] == "dynamicToolCall")
        .expect("retained tool result is missing");
    assert_eq!(tool["tool"], "read");
    assert_eq!(tool["arguments"], json!({"path":"fixture.txt"}));
    assert_eq!(tool["status"], "completed");
    assert_eq!(
        tool["contentItems"],
        json!([{"type":"inputText","text":"fixture data"}])
    );
}

#[test]
fn direct_mcp_returns_the_session_catalog_and_invokes_the_exact_permitted_tool() {
    const ISOLATED: &str = "YCODING_TEST_NATIVE_MCP_FIXTURE";
    if std::env::var_os(ISOLATED).is_none() {
        assert!(
            child_output::status(std::process::Command::new(std::env::current_exe().unwrap())
                .env(ISOLATED, "1")
                .args([
                    "--exact",
                    "direct_mcp_returns_the_session_catalog_and_invokes_the_exact_permitted_tool"
                ])
                , None)
                .unwrap()
                .success()
        );
        return;
    }
    production_owner::run(|host| Box::pin(direct_mcp_fixture(host)));
}

async fn direct_mcp_fixture(host: &production_owner::Host) {
    const THREAD: &str = "ses_native_mcp_fixture";
    const CHILD: &str = "ses_native_mcp_fixture_child";
    const ARCHIVED: &str = "ses_native_mcp_fixture_archived";
    const MOVING: &str = "ses_native_mcp_fixture_moving";
    let root = std::env::temp_dir().join(format!("ycoding-native-mcp-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let roots = config::Roots::development(&root).unwrap();
    roots.initialize().unwrap();
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let destination = workspace.join("moved");
    fs::create_dir(&destination).unwrap();
    let placement = workspace.to_str().unwrap();
    let store = host.retain(
        Store::initialize(
            root.join("core.redb"),
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([37; 16], 1),
        )
        .unwrap(),
        Some(&root),
    );
    // The seeded Sessions must survive production's initial retention sweep.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap();
    let recent = |id| {
        let mut row = fixture_row(id, placement);
        row.time_created = now;
        row.time_updated = now;
        row
    };
    let row = recent(THREAD);
    let mut child = recent(CHILD);
    child.parent_id = Some(THREAD.into());
    let worktree = placement.to_owned();
    store
        .submit(move |tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: row.project_id.clone(),
                    worktree: worktree.into(),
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
            SessionTable::insert(tx, &row)?;
            SessionTable::insert(tx, &child)
        })
        .unwrap()
        .await
        .unwrap();
    let table = root.join("table.json");
    let log = root.join("mcp.log");
    let definition = |name| {
        json!({"name":name,"description":"Echo fixture","inputSchema":{
        "type":"object","properties":{"text":{"type":"string"}},"required":["text"],"additionalProperties":false}})
    };
    let mut echo = definition("echo");
    echo["_meta"] = json!({"connector_id":"connector_fixture"});
    let ping = json!({"name":"ping","description":"Ping fixture","inputSchema":{"type":"object","maxProperties":0},"_meta":{"connectorId":"connector_other"}});
    let resource = json!({"uri":"fixture://item","name":"Fixture resource"});
    let template = json!({"uriTemplate":"fixture://{item}","name":"Fixture template"});
    let result = json!({"content":[{"type":"text","text":"from MCP"}],"structuredContent":{"echo":"fixture"},"isError":false});
    fs::write(
        &table,
        json!({"capabilities":{"tools":{},"resources":{}},"log":log,
        "responses":{"tools/list":{"":{"tools":[echo,ping],"nextCursor":"second","_meta":{"page":1}},
                                        "second":{"tools":[definition("hidden")],"_meta":{"page":2}}},
                       "resources/list":{"":{"resources":[resource]}},
                       "resources/templates/list":{"":{"resourceTemplates":[template]}}},
        "calls":{"echo":{"result":result},"ping":{"result":{"content":[],"isError":null,"structuredContent":null,"_meta":null}}}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        workspace.join("ycoding.json"),
        json!({
            "mcp":{"servers":{"fixture":{"type":"local","command":["python3",
                concat!(env!("CARGO_MANIFEST_DIR"), "/../core/tests/mcp_table.py"),table]},
                "disabled":{"type":"remote","url":"https://fixture:password@example.invalid:8443/mcp?query=fixture#anchor",
                    "headers":{"Authorization":"Bearer fixture-token","X-Private-Header":"fixture-header"},
                    "disabled":true,"oauth":false}}},
            "permissions":[{"action":"fixture_echo","resource":"*","effect":"ask"},
                {"action":"fixture_ping","resource":"*","effect":"allow"},
                {"action":"fixture_hidden","resource":"*","effect":"deny"}]
        })
        .to_string(),
    )
    .unwrap();
    let core = Core::production(
        &host.owner,
        store,
        Production {
            analytics: roots.data.join("analytics"),
            configuration: config::LoadOptions {
                directory: workspace.clone(),
                roots: roots.clone(),
                project: true,
                file: None,
                content: None,
                env: Default::default(),
            },
            catalog: models_dev::Options {
                source: "https://example.invalid".into(),
                cache: roots.cache.join("catalog.json"),
                file: None,
                bundled: Some(parse_json("{}").unwrap()),
                fetch: false,
                user_agent: "fixture".into(),
            },
            steer: None,
            ripgrep: "rg".into(),
            meeting: false,
        },
    )
    .await
    .unwrap();
    let mut config = services(LocalAuth::with_password(PASSWORD), false);
    config.core = Some(core);
    let runtime = RuntimeFixture::start_with("mcp-fixture", config, &roots.config).await;
    let observer = Native::new(runtime.registration.0.clone(), workspace.clone());
    let wrong_scope = observer
        .client()
        .await
        .unwrap()
        .call(
            "native.mcp.list",
            ycoding_client::Scope::Session(THREAD.into()),
            ycoding_client::from_json(
                parse_json(
                    &json!({"target":{"sessionID":"ses_native_mcp_other",
            "expectedDirectory":placement,"expectedProjectID":"prj_one"}})
                    .to_string(),
                )
                .unwrap(),
            ),
        )
        .await;
    assert!(
        matches!(&wrong_scope, Err(ycoding_client::Error::Server { type_name, .. }) if type_name == "ycoding.v5.InvalidRequestError"),
        "unexpected wrong-scope result: {wrong_scope:?}"
    );
    let mut peer = runtime.open(placement).await;
    peer.call(
        "thread/resume",
        json!({"threadId":THREAD,"excludeTurns":true}),
    )
    .await;
    let status = peer
        .call(
            "mcpServerStatus/list",
            json!({"threadId":THREAD,
        "serverName":"fixture","detail":"toolsAndAuthOnly","limit":100}),
        )
        .await;
    assert_eq!(status["data"].as_array().unwrap().len(), 1, "{status}");
    assert_eq!(status["data"][0]["name"], "fixture");
    assert_eq!(
        status,
        json!({"data":[{"name":"fixture","environmentId":null,"runtimeStatus":"connected",
        "pluginId":null,"httpOrigin":null,"serverInfo":{"name":"table","title":null,"version":"1.0.0",
        "description":null,"icons":null,"websiteUrl":null},
        "serverCapabilities":{"tools":{},"resources":{}},"toolListMeta":{"page":1},
        "tools":{"echo":echo,"ping":ping},"toolsError":null,"resources":[],"resourceTemplates":[],
        "authStatus":"unsupported"}],"nextCursor":null})
    );
    for (connector, tools) in [
        ("connector_fixture", json!({"echo":echo})),
        ("connector_other", json!({"ping":ping})),
        ("connector_missing", json!({})),
    ] {
        let filtered = peer
            .call(
                "mcpServerStatus/list",
                json!({"threadId":THREAD,"serverName":"fixture","connectorId":connector}),
            )
            .await;
        assert_eq!(filtered["data"][0]["tools"], tools);
        assert_eq!(filtered["data"][0]["resources"], json!([resource]));
        assert_eq!(filtered["data"][0]["resourceTemplates"], json!([template]));
    }
    let disabled = peer
        .call(
            "mcpServerStatus/list",
            json!({"threadId":THREAD,"serverName":"disabled","environmentId":null}),
        )
        .await;
    assert_eq!(
        disabled["data"][0],
        json!({"name":"disabled","environmentId":null,"runtimeStatus":"disabled",
        "pluginId":null,"httpOrigin":"https://example.invalid:8443","serverInfo":null,"serverCapabilities":null,
        "toolListMeta":null,"tools":{},"toolsError":null,"resources":[],"resourceTemplates":[],"authStatus":"unknown"})
    );
    for tool in ["hidden", "read", "missing"] {
        let rejected = peer
            .request(
                "mcpServer/tool/call",
                json!({"threadId":THREAD,
            "server":"fixture","tool":tool,"arguments":{"text":"forbidden"}}),
            )
            .await;
        assert_eq!(rejected["error"]["code"], -32602, "{rejected}");
    }
    let method = "mcpServer/tool/call";
    let bad_arguments = peer
        .request(
            method,
            json!({"threadId":THREAD,"server":"fixture","tool":"echo","arguments":{"text":7}}),
        )
        .await;
    assert_eq!(bad_arguments["error"]["code"], -32602, "{bad_arguments}");
    // Give the approval scenario its own app-server request budget.
    peer.close().await;
    let mut peer = runtime.open(placement).await;
    peer.call(
        "thread/resume",
        json!({"threadId":THREAD,"excludeTurns":true}),
    )
    .await;
    let params = json!({"threadId":THREAD,"server":"fixture",
        "tool":"echo","arguments":{"text":"fixture"},"_meta":{"thread_id":THREAD,"threadId":THREAD}});
    let permissions = || {
        observer.call(
            "session.permission.list",
            ycoding_client::Scope::Session(THREAD.into()),
            json!({"params":{"sessionID":THREAD}}),
        )
    };
    let call = peer.begin(method, params.clone()).await;
    let first = peer.server_request("mcpServer/elicitation/request").await;
    assert_eq!(first["params"]["threadId"], THREAD);
    assert!(first["params"].get("turnId").is_none(), "{first}");
    let pending = permissions().await.unwrap();
    assert_eq!(pending.as_array().unwrap().len(), 1, "{pending}");
    assert_eq!(pending[0]["action"], "fixture_echo");
    assert!(pending[0]["source"].is_null(), "{pending}");
    peer.send(json!({"method":"$/cancelRequest","params":{"id":call}}))
        .await;
    assert_eq!(peer.response(call, method).await["error"]["code"], -32800);
    let cancelled = peer.notification("serverRequest/resolved").await;
    assert_eq!(cancelled["params"]["requestId"], first["id"]);
    assert_eq!(permissions().await.unwrap(), json!([]));
    let call = peer.begin(method, params).await;
    let approval = peer.server_request("mcpServer/elicitation/request").await;
    assert_ne!(approval["id"], first["id"]);
    peer.send(
        json!({"id":approval["id"],"result":{"action":"accept","content":{"choice":"once"}}}),
    )
    .await;
    let actual = peer.response(call, method).await;
    assert_eq!(actual["result"], result, "{actual}");
    let default_arguments = peer
        .call(
            method,
            json!({"threadId":THREAD,"server":"fixture","tool":"ping","_meta":"opaque"}),
        )
        .await;
    assert_eq!(default_arguments, json!({"content":[]}));
    let child_scope = ycoding_client::Scope::Session(CHILD.into());
    let child_target =
        json!({"sessionID":CHILD,"expectedDirectory":placement,"expectedProjectID":"prj_one"});
    let child_catalog = observer
        .call(
            "native.mcp.list",
            child_scope.clone(),
            json!({"target":child_target}),
        )
        .await
        .unwrap();
    assert!(
        child_catalog["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|server| server["tools"]["ping"] == ping)
    );
    let child_input = observer
        .call(
            "native.mcp.call",
            child_scope,
            json!({"target":child_target,
        "server":"fixture","tool":"ping","arguments":{}}),
        )
        .await;
    assert!(
        matches!(&child_input, Err(fault) if fault.code == -32602 && fault.message.contains("root Session")),
        "{child_input:?}"
    );
    let create = async |id: &str| {
        let recorded = observer
            .call(
                "session.create",
                ycoding_client::Scope::Location(ycoding_client::Location {
                    directory: placement.into(),
                    workspace_id: None,
                }),
                json!({"payload":{"id":id,"location":{"directory":placement},
                    "model":{"id":"fixture-model","providerID":"openai"}}}),
            )
            .await
            .unwrap();
        assert_eq!(recorded["id"], id);
        json!({"sessionID":id,"expectedDirectory":recorded["location"]["directory"],
            "expectedProjectID":recorded["projectID"]})
    };
    peer.close().await;
    let archived_target = create(ARCHIVED).await;
    let mut peer = runtime.open(placement).await;
    peer.call(
        "thread/resume",
        json!({"threadId":ARCHIVED,"excludeTurns":true}),
    )
    .await;
    peer.call("thread/archive", json!({"threadId":ARCHIVED}))
        .await;
    let archived = observer
        .call(
            "native.mcp.call",
            ycoding_client::Scope::Session(ARCHIVED.into()),
            json!({"target":archived_target,
            "server":"fixture","tool":"echo","arguments":{"text":"archived"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(archived.code, -32602);
    assert!(archived.message.contains("lifecycle"), "{archived:?}");
    peer.close().await;
    let old_target = create(MOVING).await;
    let mut peer = runtime.open(placement).await;
    peer.call(
        "thread/resume",
        json!({"threadId":MOVING,"excludeTurns":true}),
    )
    .await;
    peer.call(
        "thread/resume",
        json!({"threadId":THREAD,"excludeTurns":true}),
    )
    .await;
    let scope = ycoding_client::Scope::Session(MOVING.into());
    let pending_call = observer.call(
        "native.mcp.call",
        scope.clone(),
        json!({"target":old_target,
        "server":"fixture","tool":"echo","arguments":{"text":"stale placement"}}),
    );
    let move_session = async {
        let review = peer.server_request("mcpServer/elicitation/request").await;
        assert_eq!(review["params"]["threadId"], MOVING);
        observer
            .client()
            .await
            .unwrap()
            .call(
                "session.move",
                scope.clone(),
                ycoding_client::from_json(
                    parse_json(
                        &json!({"params":{"sessionID":MOVING},
                    "payload":{"directory":destination}})
                        .to_string(),
                    )
                    .unwrap(),
                ),
            )
            .await
            .unwrap_or_else(|error| match error {
                ycoding_client::Error::Server { type_name, payload } => {
                    panic!(
                        "{type_name}: {}",
                        ycoding_core::ycoding_schema::stringify_json(
                            &ycoding_client::to_json(payload).unwrap()
                        )
                    )
                }
                error => panic!("{error}"),
            })
    };
    let (stale_call, _) = timeout(RPC_TIMEOUT, async {
        futures_util::join!(pending_call, move_session)
    })
    .await
    .expect("Session move must settle and cancel a direct call awaiting review");
    assert_eq!(stale_call.unwrap_err().code, -32602);
    let stale_list = observer
        .client()
        .await
        .unwrap()
        .call(
            "native.mcp.list",
            scope,
            ycoding_client::from_json(
                parse_json(&json!({"target":old_target}).to_string()).unwrap(),
            ),
        )
        .await
        .unwrap_err();
    match stale_list {
        ycoding_client::Error::Server { type_name, payload } => {
            assert_eq!(type_name, "ycoding.v5.InvalidRequestError");
            let payload: Value =
                serde_json::from_str(&ycoding_core::ycoding_schema::stringify_json(
                    &ycoding_client::to_json(payload).unwrap(),
                ))
                .unwrap();
            assert!(
                payload["message"].as_str().unwrap().contains("placement"),
                "{payload}"
            );
        }
        error => panic!("Expected the runtime to reject stale placement: {error}"),
    }
    assert_eq!(
        peer.notification("thread/status/changed").await,
        json!({"method":"thread/status/changed","params":{"threadId":MOVING,"status":{"type":"notLoaded"}}})
    );
    assert_eq!(
        peer.call("thread/loaded/list", json!({})).await["data"],
        json!([THREAD])
    );
    let sibling_catalog = peer
        .call(
            "mcpServerStatus/list",
            json!({"threadId":THREAD,"serverName":"fixture","detail":"toolsAndAuthOnly"}),
        )
        .await;
    assert_eq!(sibling_catalog["data"][0]["tools"]["ping"], ping);
    let mut calls: Vec<Value> = fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|frame: &Value| frame["method"] == "tools/call")
        .collect();
    let mut tokens = std::collections::BTreeSet::new();
    for call in &mut calls {
        let meta = call["params"]
            .as_object_mut()
            .unwrap()
            .remove("_meta")
            .unwrap();
        let token = meta["progressToken"].as_u64().unwrap();
        assert!(
            tokens.insert(token),
            "MCP request reused progress token {token}"
        );
        assert_eq!(meta, json!({"progressToken":token}));
    }
    assert_eq!(
        calls,
        [
            json!({"method":"tools/call","params":{"name":"echo","arguments":{"text":"fixture"}}}),
            json!({"method":"tools/call","params":{"name":"ping","arguments":{}}}),
        ]
    );
    peer.close().await;
    runtime.shutdown().await;
}

#[compio::test]
async fn direct_mcp_requires_the_same_live_session_in_every_selector() {
    const THREAD: &str = "ses_native_app_mcp";
    const FOREIGN: &str = "ses_native_app_mcp_foreign";
    world()
        .store
        .submit(|tx| {
            SessionTable::insert(tx, &fixture_row(THREAD, WORKSPACE))?;
            SessionTable::insert(tx, &fixture_row(FOREIGN, RUNNER_WORKSPACE))?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let runtime = RuntimeFixture::start("mcp-scope").await;
    let mut peer = runtime.open(WORKSPACE).await;
    for (method, params) in [
        ("mcpServerStatus/list", json!({"threadId":FOREIGN})),
        ("mcpServerStatus/list", json!({"cwd":WORKSPACE})),
        (
            "mcpServer/tool/call",
            json!({"threadId":THREAD,"server":"fixture","tool":"echo"}),
        ),
    ] {
        let rejected = peer.request(method, params).await;
        assert_eq!(rejected["error"]["code"], -32602, "{rejected}");
        assert!(rejected.get("result").is_none());
    }
    peer.call(
        "thread/resume",
        json!({"threadId":THREAD,"excludeTurns":true}),
    )
    .await;
    for (method, params, reason) in [
        (
            "mcpServer/tool/call",
            json!({"threadId":THREAD,"server":"fixture","tool":"echo",
            "_meta":{"thread_id":FOREIGN,"threadId":THREAD}}),
            "threadId",
        ),
        (
            "mcpServerStatus/list",
            json!({"threadId":THREAD,"serverName":"fixture","environmentId":"env_other"}),
            "environmentId",
        ),
        (
            "mcpServer/tool/call",
            json!({"threadId":THREAD,"server":"fixture","tool":"echo","environmentId":"env_other"}),
            "environmentId",
        ),
        (
            "mcpServerStatus/list",
            json!({"threadId":THREAD,"connectorId":7}),
            "connectorId",
        ),
    ] {
        let rejected = peer.request(method, params).await;
        assert_eq!(rejected["error"]["code"], -32602, "{rejected}");
        assert!(
            rejected["error"]["message"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{rejected}"
        );
        assert!(rejected.get("result").is_none());
    }
    peer.close().await;
    runtime.shutdown().await;
}

#[compio::test]
async fn registered_app_server_lists_workspace_threads_and_rejects_outside_reads() {
    const INVENTORY_THREAD: &str = "ses_native_app_inventory";
    const OUTSIDE_THREAD: &str = "ses_native_app_outside";
    world()
        .store
        .submit(|tx| {
            SessionTable::insert(tx, &fixture_row(INVENTORY_THREAD, WORKSPACE))?;
            SessionTable::insert(tx, &fixture_row(OUTSIDE_THREAD, RUNNER_WORKSPACE))?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let runtime = RuntimeFixture::start("inventory").await;
    let mut peer = runtime.open(WORKSPACE).await;
    let result = peer
        .call(
            "thread/list",
            json!({"includedThreadIds":[INVENTORY_THREAD,OUTSIDE_THREAD]}),
        )
        .await;
    let rows = result["data"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_thread_info(&rows[0], INVENTORY_THREAD, WORKSPACE);
    assert_eq!(rows[0]["status"], json!({"type":"idle"}));
    let result = peer
        .call("thread/read", json!({"threadId":INVENTORY_THREAD}))
        .await;
    assert_thread_info(&result["thread"], INVENTORY_THREAD, WORKSPACE);
    let outside = peer
        .request(
            "thread/read",
            json!({"threadId":OUTSIDE_THREAD,"includeTurns":true}),
        )
        .await;
    assert_eq!(outside["error"]["code"], -32602, "{outside}");
    assert!(outside.get("result").is_none());
    peer.close().await;
    runtime.shutdown().await;
}

#[compio::test]
async fn reconnect_attaches_a_thread_and_rehydrates_all_structured_conversation_pages() {
    seed_history().await;
    world()
        .core
        .sessions
        .publish(session::NewEvent {
            id: "evt_native_app_large".into(),
            aggregate_id: HISTORY.into(),
            created: 104,
            type_: "session.synthetic.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", HISTORY)
                .field(
                    "text",
                    &LosslessString::from(
                        "x".repeat(ycoding_protocol::limits::SERVER_FRAME_BYTES as usize),
                    ),
                )
                .finish(),
        })
        .await
        .unwrap();
    let runtime = RuntimeFixture::start("history").await;
    let observer = Native::new(runtime.registration.0.clone(), WORKSPACE.into());
    let autonomy = observer
        .call(
            "session.autonomy.get",
            ycoding_client::Scope::Session(HISTORY.into()),
            json!({"params":{"sessionID":HISTORY}}),
        )
        .await
        .unwrap();
    assert_eq!(autonomy["effective"]["guardrailsEnabled"], true);
    let mut first = runtime.open(WORKSPACE).await;
    let observed = first
        .call(
            "thread/read",
            json!({"threadId":HISTORY,"includeTurns":true}),
        )
        .await;
    assert_conversation(&observed["thread"]);
    let opened = first
        .call("thread/resume", json!({"threadId":HISTORY}))
        .await;
    assert_eq!(opened["model"], "fixture-model");
    assert_conversation(&opened["thread"]);
    assert_eq!(
        first.call("thread/loaded/list", json!({})).await["data"],
        json!([HISTORY])
    );
    first.close().await;

    let mut again = runtime.open(WORKSPACE).await;
    assert_eq!(
        again.call("thread/loaded/list", json!({})).await["data"],
        json!([])
    );
    let resumed = again
        .call("thread/resume", json!({"threadId":HISTORY}))
        .await;
    assert_conversation(&resumed["thread"]);
    assert_eq!(resumed["thread"]["turns"], opened["thread"]["turns"]);
    let read = again
        .call(
            "thread/read",
            json!({"threadId":HISTORY,"includeTurns":true}),
        )
        .await;
    assert_eq!(read["thread"]["turns"], resumed["thread"]["turns"]);
    again.close().await;
    runtime.shutdown().await;
}

fn pending_texts(id: &Id) -> Vec<String> {
    let mut texts = world()
        .core
        .sessions
        .pending_list(id)
        .unwrap()
        .into_iter()
        .map(|row| {
            let session_pending::LegacyInfo::User(user) = row.info().unwrap() else {
                panic!("expected native user input");
            };
            user.data.text.to_utf8().unwrap()
        })
        .collect::<Vec<_>>();
    texts.sort();
    texts
}

#[compio::test]
async fn actual_turn_controls_admit_input_and_interrupt_only_the_exact_running_turn() {
    world()
        .store
        .submit(|tx| SessionTable::insert(tx, &fixture_row(TURN_SESSION, RUNNER_WORKSPACE)))
        .unwrap()
        .await
        .unwrap();
    let id = Id::new(TURN_SESSION).unwrap();
    let runtime = RuntimeFixture::start("turns").await;
    let mut peer = runtime.open(RUNNER_WORKSPACE).await;
    assert_thread_info(
        &peer
            .call("thread/resume", json!({"threadId":TURN_SESSION}))
            .await["thread"],
        TURN_SESSION,
        RUNNER_WORKSPACE,
    );
    let result = peer.call("turn/start", json!({"threadId":TURN_SESSION,"clientUserMessageId":"fixture-start","input":[{"type":"text","text":"Start fixture work","text_elements":[]}]})).await;
    let turn = result["turn"]["id"].as_str().unwrap();
    assert!(!turn.is_empty());
    assert_eq!(result["turn"]["status"], "inProgress");
    timeout(RPC_TIMEOUT, world().active_children.started(&id))
        .await
        .expect("waiting Runner did not start");
    assert_eq!(pending_texts(&id), ["Start fixture work"]);
    let started = peer.notification("turn/started").await;
    assert_eq!(started["params"]["threadId"], TURN_SESSION);
    assert_eq!(started["params"]["turn"]["id"], turn);
    assert_eq!(started["params"]["turn"]["status"], "inProgress");

    let steer = |expected: &str, input: &str| json!({"threadId":TURN_SESSION,"expectedTurnId":expected,"input":[{"type":"text","text":input,"text_elements":[]}]});
    let wrong = peer
        .request(
            "turn/steer",
            steer("msg_unrelated_fixture_turn", "Must not be admitted"),
        )
        .await;
    assert!(wrong["error"].is_object(), "stale steer accepted: {wrong}");
    assert_eq!(pending_texts(&id), ["Start fixture work"]);
    let receipt = peer
        .call("turn/steer", steer(turn, "Steer fixture work"))
        .await;
    assert_eq!(receipt["turnId"], turn);
    assert_eq!(
        pending_texts(&id),
        ["Start fixture work", "Steer fixture work"]
    );

    let stale = peer
        .request(
            "turn/interrupt",
            json!({"threadId":TURN_SESSION,"turnId":"msg_unrelated_fixture_turn"}),
        )
        .await;
    assert!(
        stale["error"].is_object(),
        "stale interrupt succeeded: {stale}"
    );
    assert!(world().core.execution.is_active(&id));
    assert_eq!(
        pending_texts(&id),
        ["Start fixture work", "Steer fixture work"]
    );
    assert_eq!(
        peer.call(
            "turn/interrupt",
            json!({"threadId":TURN_SESSION,"turnId":turn})
        )
        .await,
        json!({})
    );
    timeout(RPC_TIMEOUT, world().core.execution.await_idle(&id))
        .await
        .unwrap();
    assert!(!world().core.execution.is_active(&id));
    assert!(pending_texts(&id).is_empty());
    let completed = peer.notification("turn/completed").await;
    assert_eq!(completed["params"]["threadId"], TURN_SESSION);
    assert_eq!(completed["params"]["turn"]["id"], turn);
    assert_eq!(completed["params"]["turn"]["status"], "interrupted");
    peer.close().await;
    runtime.shutdown().await;
}
