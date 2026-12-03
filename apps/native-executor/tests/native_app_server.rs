#[path = "../../runtime/tests/support/mod.rs"]
mod support;

use native_executor::{native::Native, server::serve};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use support::{record, services, start, world};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf},
    task::JoinHandle,
    time::timeout,
};
use ycoding_core::{
    ycoding_schema::{parse_json, session::Id, session_pending},
    ycoding_store::session::{self, MessageTable, SessionTable},
};
use ycoding_runtime::{LocalAuth, Server, standard};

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
        let config = services(LocalAuth::with_password(PASSWORD), true);
        let identity = config.identity.clone();
        let server = start(config, standard().unwrap()).await;
        let path = world()
            .global_config
            .join(format!("native-app-{label}.json"));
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
        let home = world().global_config.clone();
        let native = Arc::new(Native::new(self.registration.0.clone(), workspace.clone()));
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (read, write) = tokio::io::split(client);
        let (input, output) = tokio::io::split(server);
        let task =
            tokio::spawn(async move { serve(input, output, native, &workspace, home).await });
        let mut peer = AppPeer {
            input: BufReader::new(read),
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
        assert_eq!(result["codexHome"], json!(world().global_config));
        assert_eq!(result["platformFamily"], std::env::consts::FAMILY);
        assert_eq!(result["platformOs"], std::env::consts::OS);
        peer.send(json!({"method":"initialized"})).await;
        peer
    }

    async fn shutdown(self) {
        self.server.shutdown().await.unwrap();
    }
}

struct AppPeer {
    input: BufReader<ReadHalf<DuplexStream>>,
    output: WriteHalf<DuplexStream>,
    task: JoinHandle<std::io::Result<()>>,
    next: u64,
    notices: Vec<Value>,
}

impl AppPeer {
    async fn send(&mut self, request: Value) {
        let mut bytes = serde_json::to_vec(&request).unwrap();
        bytes.push(b'\n');
        timeout(RPC_TIMEOUT, self.output.write_all(&bytes))
            .await
            .unwrap()
            .unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"id":id,"method":method,"params":params}))
            .await;
        timeout(RPC_TIMEOUT, async {
            loop {
                let frame = self.frame(method).await;
                if frame.get("id").is_some() {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnect_attaches_a_thread_and_rehydrates_all_structured_conversation_pages() {
    seed_history().await;
    let runtime = RuntimeFixture::start("history").await;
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
