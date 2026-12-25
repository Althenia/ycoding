use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
};
use futures_channel::oneshot;
use futures_util::FutureExt;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use ycoding_core::resources::{credential, model::quota};
use ycoding_core::ycoding_schema::{location, parse_json};
use ycoding_core::ycoding_store::{Store, resources::Secret};

#[derive(Clone)]
pub enum Reply {
    Used(u32),
    Hold,
    Status(u16, &'static str),
}

#[derive(Default)]
struct Ledger {
    replies: BTreeMap<String, Reply>,
    calls: BTreeMap<String, usize>,
    held: BTreeMap<String, Vec<oneshot::Sender<Reply>>>,
    closed: usize,
}

pub struct Endpoint {
    pub url: String,
    ledger: Arc<Mutex<Ledger>>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<ycoding_core::exec::TaskHandle<()>>,
}

impl Endpoint {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let ledger = Arc::new(Mutex::new(Ledger::default()));
        let (stop, mut stopped) = oneshot::channel();
        let shared = ledger.clone();
        let task = ycoding_core::exec::spawn_local(async move {
            let mut tasks = ycoding_core::exec::JoinSet::new();
            loop {
                let (mut socket, _) = futures_util::select! {
                    _ = (&mut stopped).fuse() => break,
                    accepted = listener.accept().fuse() => accepted.unwrap(),
                };
                let ledger = shared.clone();
                tasks.spawn_local(async move {
                    let mut bytes = Vec::new();
                    while !bytes.ends_with(b"\r\n\r\n") {
                        let BufResult(count, byte) = socket.read(Vec::with_capacity(1)).await;
                        if count.unwrap_or(0) != 1 {
                            return;
                        }
                        bytes.push(byte[0]);
                        assert!(bytes.len() <= 8192);
                    }
                    let headers = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
                    assert!(headers.starts_with("get /wham/usage http/1.1\r\n"), "{headers}");
                    let token = headers
                        .split("authorization: bearer ")
                        .nth(1)
                        .and_then(|rest| rest.split("\r\n").next())
                        .unwrap_or_default()
                        .to_owned();
                    let (reply, release) = {
                        let mut ledger = ledger.lock().unwrap();
                        *ledger.calls.entry(token.clone()).or_default() += 1;
                        let reply = ledger
                            .replies
                            .get(&token)
                            .cloned()
                            .unwrap_or(Reply::Used(10));
                        let release = matches!(reply, Reply::Hold).then(|| {
                            let (send, receive) = oneshot::channel();
                            ledger.held.entry(token.clone()).or_default().push(send);
                            receive
                        });
                        (reply, release)
                    };
                    let reply = match release {
                        Some(release) => {
                            let mut read = std::pin::pin!(socket.read(Vec::with_capacity(1)).fuse());
                            let mut release = std::pin::pin!(release.fuse());
                            futures_util::select! {
                                released = release => match released {
                                    Ok(reply) => reply,
                                    Err(_) => return,
                                },
                                _ = read => {
                                    ledger.lock().unwrap().closed += 1;
                                    return;
                                }
                            }
                        }
                        None => reply,
                    };
                    let (status, headers, body) = match reply {
                        Reply::Used(used) => (
                            200,
                            "",
                            format!(
                                r#"{{"rate_limits":{{"primary_window":{{"used_percent":{used},"limit_window_seconds":18000}}}}}}"#
                            ),
                        ),
                        Reply::Status(status, headers) => (status, headers, "{}".to_owned()),
                        Reply::Hold => unreachable!(),
                    };
                    let _ = socket
                        .write_all(
                            format!(
                                "HTTP/1.1 {status} Fixture\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .into_bytes(),
                        )
                        .await;
                });
            }
            while tasks.join_next().await.is_some() {}
        });
        Self {
            url,
            ledger,
            stop: Some(stop),
            task: Some(task),
        }
    }

    pub fn reply(&self, token: &str, reply: Reply) {
        self.ledger
            .lock()
            .unwrap()
            .replies
            .insert(token.into(), reply);
    }

    pub fn calls(&self, token: &str) -> usize {
        self.ledger
            .lock()
            .unwrap()
            .calls
            .get(token)
            .copied()
            .unwrap_or(0)
    }

    pub fn total_calls(&self) -> usize {
        self.ledger.lock().unwrap().calls.values().sum()
    }

    pub fn held(&self, token: &str) -> usize {
        self.ledger
            .lock()
            .unwrap()
            .held
            .get(token)
            .map_or(0, Vec::len)
    }

    pub fn closed(&self) -> usize {
        self.ledger.lock().unwrap().closed
    }

    pub async fn settled<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut work = std::pin::pin!(work.fuse());
        ycoding_core::exec::timeout(Duration::from_secs(30), async {
            loop {
                futures_util::select! {
                    done = work => return Some(done),
                    _ = ycoding_core::exec::sleep(Duration::from_millis(10)).fuse() => {
                        let holding = self
                            .ledger
                            .lock()
                            .unwrap()
                            .held
                            .values()
                            .flatten()
                            .any(|waiter| !waiter.is_canceled());
                        if holding {
                            return None;
                        }
                    }
                }
            }
        })
        .await
        .expect("the quota check neither finished nor reached the held endpoint")
    }

    pub fn release(&self, token: &str) {
        self.release_with(token, Reply::Used(20));
    }

    pub fn release_with(&self, token: &str, reply: Reply) {
        let waiting = self
            .ledger
            .lock()
            .unwrap()
            .held
            .remove(token)
            .unwrap_or_default();
        self.reply(token, reply.clone());
        for waiter in waiting {
            let _ = waiter.send(reply.clone());
        }
    }

    pub fn endpoints(&self) -> quota::Endpoints {
        quota::Endpoints(BTreeMap::from([
            ("openai".into(), self.url.clone()),
            ("codex".into(), self.url.clone()),
        ]))
    }

    pub async fn close(mut self) {
        let _ = self.stop.take().unwrap().send(());
        let _ = self.task.take().unwrap().await;
    }
}

pub fn location(directory: &str) -> location::Ref {
    use ycoding_core::ycoding_schema::DomainDecode;
    location::Ref::decode(&parse_json(&format!(r#"{{"directory":"{directory}"}}"#)).unwrap())
        .unwrap()
}

pub async fn account(credentials: &credential::Service, id: &str, label: &str, token: &str) {
    credentials
        .create(
            id.into(),
            "openai".into(),
            Some(label.into()),
            Secret::new(
                parse_json(&format!(
                    r#"{{"type":"oauth","methodID":"chatgpt-browser","refresh":"refresh-{token}","access":"{token}","expires":9007199254740991}}"#
                ))
                .unwrap(),
            )
            .unwrap(),
            0,
        )
        .await
        .unwrap();
}

pub fn store(seed: u8) -> Store {
    use ycoding_core::ycoding_store::{Metadata, Options, native};
    Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([seed; 16], 1),
    )
    .unwrap()
}

pub async fn settle() {
    ycoding_core::exec::sleep(Duration::from_millis(150)).await;
}
