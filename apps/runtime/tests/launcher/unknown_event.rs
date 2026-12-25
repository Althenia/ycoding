use super::{request, support};
use launcher::{Directory, Runtime, read, string};
use prost::Message;
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use support::{Client, basic, session_scope, success, text};
use ycoding_core::{
    ycoding_schema::parse_json,
    ycoding_store::{
        Options, Store, TableSpec, native,
        session::{self as tables, EventTable, MessageTable, SessionTable},
    },
};
use ycoding_protocol::v5;

use super::launcher;

fn provider() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || answer(stream));
        }
    });
    endpoint
}

fn answer(mut stream: TcpStream) {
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
    let reply = concat!(
        "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"pong\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    );
}

struct Fixture {
    directory: Directory,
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
        let endpoint = provider();
        let workspace = directory.0.join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        let config = directory.0.join("config").join("ycoding");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("ycoding.json"),
            format!(
                r#"{{"model":"fixture/scripted","providers":{{"fixture":{{"name":"Scripted","package":"@ai-sdk/openai-compatible","settings":{{"baseURL":"{endpoint}","apiKey":"fixture"}},"models":{{"scripted":{{"name":"Scripted","api":"chat","capabilities":{{"tools":true,"input":["text"],"output":["text"]}},"limit":{{"context":200000,"output":8000}}}}}}}}}}}}"#
            ),
        )
        .unwrap();
        let store = directory.0.join("unknown-event.redb");
        Self {
            directory,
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

    fn add_event_of_an_unknown_type(&self, session: &str) {
        let store = Store::open(
            &self.store,
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
        )
        .unwrap();
        let session = session.to_owned();
        store
            .submit(move |tx| {
                tables::append(
                    tx,
                    &tables::NewEvent {
                        id: "evt_from_a_later_version".into(),
                        aggregate_id: session.as_str().into(),
                        created: 1,
                        type_: "session.from.the.future.1".into(),
                        data: parse_json(&format!(r#"{{"sessionID":"{session}"}}"#)).unwrap(),
                    },
                    None,
                )
            })
            .unwrap()
            .wait()
            .unwrap();
    }

    fn keys<T: TableSpec>(&self) -> BTreeMap<Vec<u8>, Vec<u8>> {
        let database = Database::open(&self.store).unwrap();
        let read = database.begin_read().unwrap();
        let table = read
            .open_table(TableDefinition::<&[u8], &[u8]>::new(T::NAME))
            .unwrap();
        table
            .iter()
            .unwrap()
            .map(|entry| {
                let (key, value) = entry.unwrap();
                (key.value().to_vec(), value.value().to_vec())
            })
            .collect()
    }
}

impl Service {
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

    async fn answers(&mut self, session: &str, input: &str, content: &str) {
        let before = self.opened(session).await.matches("pong").count();
        self.prompt(session, input, content).await;
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.opened(session).await.matches("pong").count() <= before {
            assert!(
                Instant::now() < deadline,
                "{session} never answered {content}"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn stop(mut self) {
        drop(self.client);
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

#[compio::test]
async fn an_event_of_an_unknown_type_stops_neither_two_starts_nor_their_stops() {
    let fixture = Fixture::new();
    let mut service = fixture.serve().await;
    for session in ["ses_newer", "ses_healthy"] {
        service.create(&fixture.workspace, session).await;
        service
            .answers(session, &format!("msg_{session}"), "hello")
            .await;
    }
    service.stop();
    fixture.add_event_of_an_unknown_type("ses_newer");
    let events = fixture.keys::<EventTable>();
    let messages = fixture.keys::<MessageTable>();
    let sessions = fixture.keys::<SessionTable>();

    for start in ["first", "second"] {
        let mut service = fixture.serve().await;
        service
            .answers("ses_healthy", &format!("msg_healthy_{start}"), start)
            .await;
        service
            .answers("ses_newer", &format!("msg_newer_{start}"), start)
            .await;
        service.stop();
    }

    let after = fixture.keys::<EventTable>();
    assert!(
        events
            .iter()
            .all(|(key, value)| after.get(key) == Some(value))
    );
    let after = fixture.keys::<MessageTable>();
    assert!(messages.keys().all(|key| after.contains_key(key)));
    let after = fixture.keys::<SessionTable>();
    assert!(sessions.keys().all(|key| after.contains_key(key)));
}
