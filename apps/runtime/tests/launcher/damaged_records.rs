use super::{request, support};
use launcher::{Directory, Runtime, read, string};
use prost::Message;
use redb::{Database, ReadableTable, TableDefinition};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    ops::Bound,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use support::{Client, basic, session_scope, success, text};
use ycoding_core::{
    ycoding_schema::{JsonValue, parse_json, stringify_json},
    ycoding_store::{
        Options, Store, TableSpec, compression, native,
        session::{EventTable, MessageTable, SessionTable},
    },
};
use ycoding_protocol::v5;

use super::launcher;

const GROWN: &str = "GROWMARK";
const CUT: &str = "CUTMARK";
const EXTRA_UNITS: usize = 65 * 1024 * 1024;
const LEFT_OUT: &str = "left out";

#[derive(Clone, Copy)]
enum Ending {
    Stopped,
    Killed,
}

#[derive(Clone, Default)]
struct Provider {
    requests: Arc<Mutex<Vec<String>>>,
}

impl Provider {
    fn start() -> (Self, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let provider = Self::default();
        let served = provider.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let served = served.clone();
                std::thread::spawn(move || served.answer(stream));
            }
        });
        (provider, endpoint)
    }

    fn answer(&self, mut stream: TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut length = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        let body = String::from_utf8_lossy(&body).into_owned();
        self.requests.lock().unwrap().push(body.clone());
        let (asked, answered) = asked(&body);
        let call = |name: &str, arguments: &str| {
            let arguments = stringify_json(&JsonValue::String(arguments.into()));
            format!(
                r#"{{"tool_calls":[{{"index":0,"id":"call_{name}","type":"function","function":{{"name":"{name}","arguments":{arguments}}}}}]}}"#
            )
        };
        let said = |content: &str| format!(r#"{{"role":"assistant","content":"{content}"}}"#);
        let child = |prompt: &str| {
            call(
                "subagent",
                &format!(
                    r#"{{"agent":"zeus","description":"synthetic child","prompt":"{prompt}"}}"#
                ),
            )
        };
        let (deltas, finish) = if answered || asked.contains("a new prompt after the damage") {
            (vec![said("pong")], "stop")
        } else if asked.contains("start a running child") {
            (vec![child("please grow and keep running")], "tool_calls")
        } else if asked.contains("start a finished child") {
            (vec![child("please grow")], "tool_calls")
        } else if asked.contains("please grow and keep running") {
            (
                vec![said(GROWN), call("shell", r#"{"command":"sleep 120"}"#)],
                "tool_calls",
            )
        } else if asked.contains("please grow") {
            (vec![said(GROWN)], "stop")
        } else if asked.contains("please be cut") {
            (vec![said(CUT)], "stop")
        } else {
            (vec![said("pong")], "stop")
        };
        let chunk = |delta: &str, finish: &str| {
            format!(
                "data: {{\"id\":\"reply\",\"choices\":[{{\"index\":0,\"delta\":{delta},\"finish_reason\":{finish}}}]}}\n\n"
            )
        };
        let mut reply = deltas
            .iter()
            .map(|delta| chunk(delta, "null"))
            .collect::<String>();
        reply.push_str(&chunk("{}", &format!("\"{finish}\"")));
        reply.push_str("data: [DONE]\n\n");
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
            reply.len()
        );
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn since(&self, start: usize) -> String {
        self.requests.lock().unwrap()[start..].concat()
    }

    fn hears(&self, start: usize, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !self.since(start).contains(expected) {
            assert!(
                Instant::now() < deadline,
                "the provider never heard {expected:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn settle(&self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut seen = self.count();
        let mut quiet = 0;
        while quiet < 8 {
            assert!(Instant::now() < deadline, "the provider never went quiet");
            std::thread::sleep(Duration::from_millis(500));
            let now = self.count();
            quiet = if now == seen { quiet + 1 } else { 0 };
            seen = now;
        }
    }
}

fn member<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(object) => object.get(&key.into()),
        _ => None,
    }
}

fn asked(body: &str) -> (String, bool) {
    let parsed = parse_json(body).unwrap();
    let Some(JsonValue::Array(messages)) = member(&parsed, "messages") else {
        return (String::new(), false);
    };
    let role = |message: &JsonValue| {
        member(message, "role")
            .map(stringify_json)
            .unwrap_or_default()
    };
    let tail = messages
        .iter()
        .rposition(|message| role(message) == "\"assistant\"")
        .map_or(0, |last| last + 1);
    let asked = messages[tail..]
        .iter()
        .filter(|message| role(message) == "\"user\"")
        .filter_map(|message| member(message, "content"))
        .map(stringify_json)
        .collect();
    let answered = messages[tail..]
        .iter()
        .any(|message| role(message) == "\"tool\"");
    (asked, answered)
}

struct Fixture {
    directory: Directory,
    provider: Provider,
    workspace: PathBuf,
    store: PathBuf,
}

struct Service {
    runtime: Runtime,
    client: Client,
    url: String,
    password: String,
    id: String,
}

impl Fixture {
    fn new() -> Self {
        let directory = Directory::new();
        let (provider, endpoint) = Provider::start();
        let workspace = directory.0.join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        let config = directory.0.join("config").join("ycoding");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("ycoding.json"),
            format!(
                r#"{{"model":"fixture/scripted","providers":{{"fixture":{{"name":"Scripted","package":"@ai-sdk/openai-compatible","settings":{{"baseURL":"{endpoint}","apiKey":"fixture"}},"models":{{"scripted":{{"name":"Scripted","api":"chat","capabilities":{{"tools":true,"input":["text"],"output":["text"]}},"limit":{{"context":2000000000,"output":200000000}}}}}}}}}}}}"#
            ),
        )
        .unwrap();
        let store = directory.0.join("damaged.redb");
        Self {
            directory,
            provider,
            workspace,
            store,
        }
    }

    async fn serve(&self) -> Service {
        let mut command = self.directory.command("test-v1", "latest");
        command.env("YCODING_DB", &self.store);
        command.current_dir(&self.workspace);
        let runtime = Runtime::spawn(command, &["serve", "--service", "--port", "0"]);
        runtime.ready();
        let registration = read(&self.directory.registration("latest"));
        let url = string(&registration, "url");
        let password = string(&registration, "password");
        let address = url.strip_prefix("http://").unwrap().parse().unwrap();
        let client = Client::open(address, &[("authorization", basic(&password))])
            .await
            .unwrap();
        Service {
            runtime,
            client,
            url,
            password,
            id: string(&registration, "id"),
        }
    }

    fn records<T: TableSpec>(&self, change: impl Fn(&[u8]) -> Option<Vec<u8>>) -> usize {
        let database = Database::open(&self.store).unwrap();
        let write = database.begin_write().unwrap();
        let changed = {
            let mut table = write
                .open_table(TableDefinition::<&[u8], &[u8]>::new(T::NAME))
                .unwrap();
            let changes = table
                .iter()
                .unwrap()
                .filter_map(|entry| {
                    let (key, value) = entry.unwrap();
                    change(value.value()).map(|changed| (key.value().to_vec(), changed))
                })
                .collect::<Vec<_>>();
            for (key, value) in &changes {
                table.insert(key.as_slice(), value.as_slice()).unwrap();
            }
            changes.len()
        };
        write.commit().unwrap();
        changed
    }

    fn grow(&self) {
        assert!(self.records::<MessageTable>(grown) >= 1);
        assert!(self.records::<EventTable>(grown) >= 1);
    }

    fn cut(&self) {
        self.truncate::<MessageTable>(CUT);
    }

    fn truncate<T: TableSpec>(&self, holding: &str) {
        let marker = units(holding);
        let cut = self.records::<T>(|stored| {
            let (_, body) = compression::decode_framed(stored).unwrap();
            body.windows(marker.len())
                .any(|window| window == marker)
                .then(|| stored[..stored.len() / 2].to_vec())
        });
        assert_eq!(cut, 1);
    }

    fn children(&self, parent: &str) -> Vec<String> {
        let store = Store::open(
            &self.store,
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
        )
        .unwrap();
        let children = store
            .snapshot()
            .unwrap()
            .scan::<SessionTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap()
            .into_iter()
            .filter(|row| {
                row.parent_id
                    .as_ref()
                    .is_some_and(|id| id.to_utf8().unwrap() == parent)
            })
            .map(|row| row.id.to_utf8().unwrap())
            .collect();
        store.shutdown().unwrap();
        children
    }
}

fn units(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

fn grown(stored: &[u8]) -> Option<Vec<u8>> {
    let (version, body) = compression::decode_framed(stored).unwrap();
    let marker = units(GROWN);
    let start = body
        .windows(marker.len())
        .position(|window| window == marker)?;
    let count = i64::from_be_bytes(body[start - 8..start].try_into().unwrap());
    if count != GROWN.len() as i64 {
        return None;
    }
    let end = start + marker.len();
    let mut grown = vec![version];
    grown.extend_from_slice(&body[..start - 8]);
    grown.extend_from_slice(&(count + EXTRA_UNITS as i64).to_be_bytes());
    grown.extend_from_slice(&body[start..end]);
    grown.extend(units("a").repeat(EXTRA_UNITS));
    grown.extend_from_slice(&body[end..]);
    Some(grown)
}

impl Service {
    async fn listed(&mut self) -> String {
        let listed: v5::SessionListResult = success(
            self.client
                .call(
                    "session.list",
                    support::machine(),
                    v5::SessionListRequest {
                        query: v5::SessionsQuery::default(),
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        String::from_utf8_lossy(&listed.encode_to_vec()).into_owned()
    }

    async fn create(&mut self, workspace: &Path, id: &str) {
        let _: v5::SessionCreateResult = success(
            self.client
                .call(
                    "session.create",
                    support::wire::location_scope(&workspace.to_string_lossy()),
                    v5::SessionCreateRequest {
                        payload: v5::SessionCreateRequestPayload {
                            id: Some(text(id)),
                            title: Some(text(id)),
                            ..Default::default()
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
    }

    async fn prompt(&mut self, session: &str, input: &str, content: &str) {
        let _: v5::SessionPromptResult = success(
            self.client
                .call(
                    "session.prompt",
                    session_scope(session),
                    v5::SessionPromptRequest {
                        params: v5::SessionPromptRequestParams {
                            session_id: text(session),
                        },
                        payload: v5::SessionPromptRequestPayload {
                            id: Some(text(input)),
                            text: text(content),
                            text_upload: None,
                            files: None,
                            agents: None,
                            delivery: Some(v5::SessionPromptRequestPayloadDelivery::Steer as i32),
                            metadata: None,
                            resume: Some(true),
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
    }

    async fn opened(&mut self, session: &str) -> String {
        let opened: v5::SessionSnapshotResult = success(
            self.client
                .call(
                    "session.snapshot",
                    session_scope(session),
                    v5::SessionSnapshotRequest {
                        params: v5::SessionSnapshotRequestParams {
                            session_id: text(session),
                        },
                        query: v5::SessionSnapshotQuery {
                            limit: None,
                            before: None,
                            known_head: None,
                            transcript: None,
                            ..Default::default()
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        String::from_utf8_lossy(&opened.encode_to_vec()).into_owned()
    }

    async fn says(&mut self, session: &str, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !self.opened(session).await.contains(expected) {
            assert!(
                Instant::now() < deadline,
                "{session} never showed {expected}"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn end(mut self, ending: Ending) {
        drop(self.client);
        match ending {
            Ending::Killed => {
                self.runtime.child.kill().unwrap();
                self.runtime.wait();
            }
            Ending::Stopped => {
                let body = format!(r#"{{"instanceID":"{}"}}"#, self.id);
                let (status, _) = request(
                    &self.url,
                    "/api/service/stop",
                    Some(&self.password),
                    Some(&body),
                );
                assert_eq!(status, 200);
                assert!(self.runtime.wait().success(), "stop did not exit 0");
            }
        }
    }
}

async fn damaged_then_used(ask: &str, ending: Ending, damage: fn(&Fixture)) -> (String, usize) {
    let fixture = Fixture::new();
    let mut service = fixture.serve().await;
    service.create(&fixture.workspace, "ses_healthy").await;
    service.prompt("ses_healthy", "msg_healthy", "hello").await;
    service.says("ses_healthy", "pong").await;
    service.create(&fixture.workspace, "ses_damaged").await;
    service
        .prompt("ses_damaged", "msg_before", "an ordinary message before")
        .await;
    service.says("ses_damaged", "pong").await;
    let before = fixture.provider.count();
    service.prompt("ses_damaged", "msg_damage", ask).await;
    fixture.provider.hears(before, ask);
    fixture.provider.settle();
    service.end(ending);
    let children = fixture.children("ses_damaged");
    damage(&fixture);
    for _ in 0..2 {
        let mut service = fixture.serve().await;
        service.says("ses_healthy", "pong").await;
        service
            .says("ses_damaged", "an ordinary message before")
            .await;
        for child in &children {
            service.opened(child).await;
        }
        service.end(Ending::Stopped);
    }
    let mut service = fixture.serve().await;
    let asked = fixture.provider.count();
    service
        .prompt("ses_damaged", "msg_after", "a new prompt after the damage")
        .await;
    fixture
        .provider
        .hears(asked, "a new prompt after the damage");
    fixture.provider.settle();
    let sent = fixture.provider.since(asked);
    service.end(Ending::Stopped);
    (sent, children.len())
}

#[compio::test]
async fn an_idle_session_with_a_large_message_starts_and_answers() {
    let (sent, _) = damaged_then_used("please grow", Ending::Stopped, Fixture::grow).await;
    assert!(
        sent.contains(LEFT_OUT),
        "the large message was not shortened"
    );
}

#[compio::test]
async fn a_running_step_with_a_large_message_starts_and_answers() {
    let (sent, _) = damaged_then_used(
        "please grow and keep running",
        Ending::Killed,
        Fixture::grow,
    )
    .await;
    assert!(!sent.contains(GROWN), "a failed step's text was sent again");
    assert!(sent.len() < EXTRA_UNITS, "the large message was sent whole");
}

#[compio::test]
async fn a_running_child_with_a_large_message_starts_and_the_parent_answers() {
    let (_, children) =
        damaged_then_used("start a running child", Ending::Killed, Fixture::grow).await;
    assert_eq!(children, 1);
}

#[compio::test]
async fn a_finished_child_with_a_large_message_starts_and_the_parent_answers() {
    let (_, children) =
        damaged_then_used("start a finished child", Ending::Stopped, Fixture::grow).await;
    assert_eq!(children, 1);
}

#[compio::test]
async fn a_running_step_below_the_limit_starts_unchanged() {
    let (sent, _) = damaged_then_used("please grow and keep running", Ending::Killed, |_| {}).await;
    assert!(sent.contains("please grow and keep running"));
    assert!(!sent.contains(LEFT_OUT));
}

#[compio::test]
async fn a_cut_off_record_leaves_out_only_that_message() {
    let (sent, _) = damaged_then_used("please be cut", Ending::Stopped, Fixture::cut).await;
    assert!(sent.contains("an ordinary message before"));
    assert!(!sent.contains(CUT));
}

#[compio::test]
async fn a_cut_off_session_record_leaves_the_other_sessions_listed_and_answering() {
    let fixture = Fixture::new();
    let mut service = fixture.serve().await;
    service.create(&fixture.workspace, "ses_healthy").await;
    service.prompt("ses_healthy", "msg_healthy", "hello").await;
    service.says("ses_healthy", "pong").await;
    service.create(&fixture.workspace, "ses_damaged").await;
    fixture.provider.settle();
    service.end(Ending::Stopped);
    fixture.truncate::<SessionTable>("ses_damaged");
    let mut service = fixture.serve().await;
    let listed = service.listed().await;
    assert!(
        listed.contains("ses_healthy"),
        "the healthy Session is gone"
    );
    assert!(!listed.contains("ses_damaged"));
    let asked = fixture.provider.count();
    service
        .prompt("ses_healthy", "msg_after", "a new prompt after the damage")
        .await;
    fixture.provider.settle();
    let sent = fixture.provider.since(asked);
    service.end(Ending::Stopped);
    assert!(sent.contains("a new prompt after the damage"));
}
