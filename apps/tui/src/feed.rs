use crate::wire;
use serde_json::json;
use std::{future::Future, io, pin::Pin};
use tokio::time::timeout;
use ycoding_client::{Client, Domain, Error, Scope, Subscription};

#[derive(Debug)]
pub(crate) enum Feed {
    Event(Domain),
    Resubscribed,
    Lost(&'static str),
}

pub(crate) struct EventFeed {
    client: Client,
    state: State,
}

enum State {
    Live(Subscription),
    Subscribing(Pin<Box<dyn Future<Output = io::Result<Subscription>>>>),
}

impl EventFeed {
    pub(crate) async fn open(client: &Client) -> io::Result<Self> {
        Ok(Self {
            client: client.clone(),
            state: State::Live(subscribe(client.clone()).await?),
        })
    }

    pub(crate) async fn next(&mut self) -> Feed {
        loop {
            match &mut self.state {
                State::Live(stream) => match stream.next().await {
                    Ok(Some(event)) => return Feed::Event(event),
                    Err(Error::ResyncRequired(_)) => {
                        self.state = State::Subscribing(Box::pin(subscribe(self.client.clone())));
                    }
                    Ok(None) => return Feed::Lost("event stream ended"),
                    Err(Error::StreamInterrupted) => return Feed::Lost("event stream interrupted"),
                    Err(_) => return Feed::Lost("event stream failed"),
                },
                State::Subscribing(pending) => {
                    let Ok(stream) = pending.as_mut().await else {
                        return Feed::Lost("event resubscription failed");
                    };
                    self.state = State::Live(stream);
                    return Feed::Resubscribed;
                }
            }
        }
    }
}

async fn subscribe(client: Client) -> io::Result<Subscription> {
    timeout(
        wire::READ_TIMEOUT,
        client.subscribe(
            "event.subscribe",
            Scope::Global,
            wire::encode(json!({"scope":{"global":{}}})),
        ),
    )
    .await
    .map_err(|_| io::Error::other("event subscription timed out"))?
    .map_err(|_| io::Error::other("could not subscribe to the selected Session"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message as _;
    use serde_json::Value;
    use std::{
        collections::BTreeSet,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
    };
    use ycoding_client::Endpoint;
    use ycoding_moq::{Carrier, Incoming, Listener};
    use ycoding_protocol::{
        OPERATIONS,
        connection::{Budgets, Config, Connection, Decision, Direction, EventMetadata},
        decode_strict, domain_json, limits, v5,
    };

    const SOURCE: &str = "source-fixture";
    const EPOCH: &str = "connection-fixture";
    const GUARD: Duration = Duration::from_secs(5);

    struct Runtime {
        socket: Option<Carrier>,
        connection: Connection,
        now: u64,
    }

    struct Fixture {
        listener: Listener,
        origin: String,
        health: Arc<AtomicUsize>,
    }

    impl Runtime {
        fn socket(&mut self) -> &mut Carrier {
            self.socket.as_mut().unwrap()
        }

        async fn receive(&mut self) -> Vec<Decision> {
            let Incoming::Frame(bytes) = timeout(GUARD, self.socket().recv()).await.unwrap() else {
                panic!("the client closed the connection");
            };
            let token = self.connection.admit_incoming(bytes.len() as u64).unwrap();
            let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
            let request = matches!(frame.body, Some(v5::frame::Body::Request(_)));
            let ordinal = frame.delivery_ordinal;
            let decisions = self
                .connection
                .accept_incoming(&token, frame, self.now)
                .unwrap();
            assert!(
                !decisions
                    .iter()
                    .any(|decision| matches!(decision, Decision::Closed(_))),
                "the runtime rejected a client frame: {decisions:?}"
            );
            if request {
                self.connection
                    .consume(v5::LedgerClass::Normal, ordinal.unwrap(), self.now)
                    .unwrap();
            }
            decisions
        }

        async fn flush(&mut self) {
            while let Some(prepared) = self.connection.prepare_handoff(self.now) {
                let bytes = prepared.frame().encode_to_vec();
                assert!(matches!(
                    self.connection
                        .handoff(prepared, bytes.len() as u64, self.now)
                        .unwrap()
                        .as_slice(),
                    [Decision::Send(_)]
                ));
                assert!(self.socket().send(bytes));
            }
        }

        async fn request(&mut self, expected: &str) -> v5::Request {
            loop {
                for decision in self.receive().await {
                    match decision {
                        Decision::Request(request) => {
                            assert_eq!(
                                request.operation_id,
                                operation(expected).operation_id,
                                "expected {expected}"
                            );
                            return request;
                        }
                        decision => assert_eq!(decision, Decision::Established),
                    }
                }
                self.flush().await;
            }
        }

        async fn reply(&mut self, request: v5::Request, name: &str, result: Value) {
            let body = v5::frame::Body::Result(v5::Result {
                request_id: request.request_id,
                operation_id: request.operation_id,
                settlement: operation(name).settlement,
                outcome: Some(v5::result::Outcome::Success(payload(
                    &operation(name).result_type,
                    result,
                ))),
            });
            self.queue(v5::LedgerClass::Normal, body);
            self.flush().await;
        }

        async fn accept(&mut self, id: &str) {
            let request = self.request("event.subscribe").await;
            let subscribe: v5::EventSubscribeRequest = decode_strict(&request.payload).unwrap();
            assert_eq!(subscribe.scope, global());
            let request_id = request.request_id.clone();
            self.reply(request, "event.subscribe", json!({"subscription_id": id}))
                .await;
            self.connection
                .accept_subscription(
                    &request_id,
                    id.into(),
                    global(),
                    self.now,
                    Direction::Send,
                    None,
                )
                .unwrap();
        }

        async fn unsubscribed(&mut self, id: &str) {
            let request = self.request("event.unsubscribe").await;
            let unsubscribe: v5::EventUnsubscribeRequest = decode_strict(&request.payload).unwrap();
            assert_eq!(unsubscribe.subscription_id, id);
            self.reply(request, "event.unsubscribe", json!({"data": {}}))
                .await;
            self.end(id).await;
        }

        async fn end(&mut self, id: &str) {
            self.queue(
                v5::LedgerClass::Event,
                v5::frame::Body::StreamEnd(v5::StreamEnd {
                    subscription_id: id.into(),
                }),
            );
            self.flush().await;
        }

        async fn publish(&mut self, subscription: &str, id: &str) {
            let event = json!({"id": id, "created": 0, "sourceEpoch": SOURCE, "type": "models-dev.refreshed", "data": {}});
            self.connection
                .enqueue_event(
                    v5::EventRecord {
                        event_id: id.into(),
                        created_ms: 0,
                        durable: None,
                        event: payload("ycoding.v5.PublicEvent", event),
                    },
                    EventMetadata {
                        subscription_id: subscription.into(),
                        scope: global(),
                        source_epoch: SOURCE.into(),
                        message_id: None,
                        priority: v5::PriorityMode::Interactive,
                    },
                    self.now,
                )
                .unwrap();
            self.now += Budgets::default().interactive_coalesce_ms;
            self.flush().await;
        }

        fn queue(&mut self, ledger: v5::LedgerClass, body: v5::frame::Body) {
            let reserved = v5::Frame {
                revision: limits::REVISION as u32,
                connection_epoch: Some(EPOCH.into()),
                ledger: Some(ledger as i32),
                delivery_ordinal: Some(u64::MAX),
                tiny_consumed_through: Some(u64::MAX),
                body: Some(body.clone()),
            }
            .encoded_len() as u64;
            self.connection.enqueue(body, reserved, self.now).unwrap();
        }
    }

    impl Fixture {
        async fn bind() -> Self {
            let listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
            let health = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://127.0.0.1:{}/", health.local_addr().unwrap().port());
            let document = json!({
                "healthy": true,
                "version": "fixture",
                "pid": 4242,
                "sourceEpoch": SOURCE,
                "moq": {"port": listener.port(), "certificateSha256": listener.certificate_sha256()},
            })
            .to_string();
            let served = Arc::new(AtomicUsize::new(0));
            let count = served.clone();
            tokio::spawn(async move {
                loop {
                    let (mut socket, _) = health.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        socket.read_exact(&mut byte).await.unwrap();
                        request.push(byte[0]);
                    }
                    assert!(request.starts_with(b"GET /api/health HTTP/1.1\r\n"));
                    count.fetch_add(1, Ordering::SeqCst);
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{document}",
                        document.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                }
            });
            Self {
                listener,
                origin,
                health: served,
            }
        }

        async fn connect(&mut self) -> (Client, Runtime) {
            let (client, runtime) = tokio::join!(
                timeout(
                    GUARD,
                    Client::connect(Endpoint::explicit(&self.origin, None).unwrap())
                ),
                async {
                    let request = timeout(GUARD, self.listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                    let socket = request.accept(limits::CLIENT_FRAME_BYTES).await.unwrap();
                    let mut runtime = Runtime {
                        socket: Some(socket),
                        connection: Connection::new(
                            Config {
                                local_role: v5::PeerRole::Server,
                                peer_role: v5::PeerRole::LocalClient,
                                source_epoch: SOURCE.into(),
                                connection_epoch: EPOCH.into(),
                                budgets: Budgets::default(),
                                authorized_sessions: BTreeSet::new(),
                                authorized_workspaces: BTreeSet::new(),
                                reservation: None,
                                event_types: BTreeSet::from([
                                    "ycoding.v5.SessionLogItem".into(),
                                    "ycoding.v5.PublicEvent".into(),
                                ]),
                            },
                            OPERATIONS.clone(),
                            0,
                        )
                        .unwrap(),
                        now: 0,
                    };
                    assert!(runtime.receive().await.is_empty());
                    runtime.flush().await;
                    runtime
                }
            );
            (client.unwrap().unwrap(), runtime)
        }

        async fn subscribe(&mut self, id: &str) -> (Client, Runtime, EventFeed) {
            let (client, mut runtime) = self.connect().await;
            let (feed, ()) = tokio::join!(EventFeed::open(&client), runtime.accept(id));
            let mut feed = feed.unwrap();
            assert_eq!(event_type(next(&mut feed).await), "server.connected");
            (client, runtime, feed)
        }
    }

    async fn open() -> (EventFeed, Runtime) {
        let (_, runtime, feed) = Fixture::bind().await.subscribe("sub-1").await;
        (feed, runtime)
    }

    async fn next(feed: &mut EventFeed) -> Feed {
        timeout(GUARD, feed.next()).await.unwrap()
    }

    async fn resubscription(feed: &mut EventFeed, runtime: &mut Runtime, id: &str) -> Feed {
        let serve = runtime.accept(id);
        tokio::pin!(serve);
        tokio::select! {
            outcome = feed.next() => outcome,
            () = &mut serve => next(feed).await,
        }
    }

    fn event_type(feed: Feed) -> String {
        let Feed::Event(event) = feed else {
            panic!("expected an event, got {feed:?}");
        };
        wire::decode(event).unwrap()["type"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn event_id(feed: Feed) -> String {
        let Feed::Event(event) = feed else {
            panic!("expected an event, got {feed:?}");
        };
        wire::decode(event).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn operation(name: &str) -> &'static v5::OperationDescriptor {
        OPERATIONS
            .iter()
            .find(|operation| operation.diagnostic_name == name)
            .unwrap()
    }

    fn payload(name: &str, value: Value) -> v5::TypedPayload {
        v5::TypedPayload {
            type_name: name.into(),
            payload: domain_json::encode(
                name,
                &wire::encode(value),
                limits::INLINE_BODY_BYTES as usize,
            )
            .unwrap(),
        }
    }

    fn global() -> v5::Scope {
        v5::Scope {
            target: Some(v5::scope::Target::Global(v5::Empty {})),
        }
    }

    #[tokio::test]
    async fn runtime_stream_end_resubscribes_once_on_the_same_connection() {
        let (mut feed, mut runtime) = open().await;
        runtime.publish("sub-1", "evt-before").await;
        assert_eq!(event_id(next(&mut feed).await), "evt-before");

        runtime.end("sub-1").await;
        let outcome = resubscription(&mut feed, &mut runtime, "sub-2").await;
        assert!(
            matches!(outcome, Feed::Resubscribed),
            "a runtime stream end must resubscribe on the live connection, got {outcome:?}"
        );
        assert_eq!(event_type(next(&mut feed).await), "server.connected");
        runtime.publish("sub-2", "evt-after").await;
        assert_eq!(event_id(next(&mut feed).await), "evt-after");
        runtime.publish("sub-2", "evt-later").await;
        assert_eq!(event_id(next(&mut feed).await), "evt-later");
    }

    #[tokio::test]
    async fn stalled_consumer_overflow_resubscribes_without_reconnecting() {
        let (mut feed, mut runtime) = open().await;
        for sequence in 0..=limits::EVENT_BATCH_COUNT {
            runtime.publish("sub-1", &format!("evt-{sequence}")).await;
        }
        runtime.unsubscribed("sub-1").await;
        let outcome = resubscription(&mut feed, &mut runtime, "sub-2").await;
        assert!(
            matches!(outcome, Feed::Resubscribed),
            "a stalled consumer must resubscribe on the live connection, got {outcome:?}"
        );
        assert_eq!(event_type(next(&mut feed).await), "server.connected");
        runtime.publish("sub-2", "evt-after").await;
        assert_eq!(event_id(next(&mut feed).await), "evt-after");
    }

    #[tokio::test]
    async fn persistent_runtime_overflow_settles_on_the_first_connection() {
        const OVERFLOWS: usize = 5;
        let mut fixture = Fixture::bind().await;
        let (mut client, mut runtime, mut feed) = fixture.subscribe("sub-0").await;
        let mut connections = 1;
        let mut resubscriptions = 0;
        for overflow in 1..=OVERFLOWS {
            let current = format!("sub-{}", overflow - 1);
            let replacement = format!("sub-{overflow}");
            runtime.publish(&current, &format!("evt-{overflow}")).await;
            assert_eq!(event_id(next(&mut feed).await), format!("evt-{overflow}"));
            runtime.end(&current).await;
            match resubscription(&mut feed, &mut runtime, &replacement).await {
                Feed::Resubscribed => {
                    resubscriptions += 1;
                    assert_eq!(event_type(next(&mut feed).await), "server.connected");
                }
                Feed::Lost(_) => {
                    let _ = client.shutdown().await;
                    (client, runtime, feed) = fixture.subscribe(&replacement).await;
                    connections += 1;
                }
                outcome => panic!("unexpected outcome {outcome:?}"),
            }
        }
        let last = format!("sub-{OVERFLOWS}");
        runtime.publish(&last, "evt-settled").await;
        assert_eq!(event_id(next(&mut feed).await), "evt-settled");
        runtime.publish(&last, "evt-steady").await;
        assert_eq!(event_id(next(&mut feed).await), "evt-steady");
        assert_eq!(
            (
                connections,
                fixture.health.load(Ordering::SeqCst),
                resubscriptions
            ),
            (1, 1, OVERFLOWS),
            "a persistent runtime overflow must settle on the first connection (connections, health checks, resubscriptions)"
        );
    }

    #[tokio::test]
    async fn closed_transport_is_reported_as_lost() {
        let (mut feed, mut runtime) = open().await;
        runtime
            .socket
            .take()
            .unwrap()
            .close(0, "fixture closed")
            .await;
        assert!(matches!(
            next(&mut feed).await,
            Feed::Lost("event stream interrupted")
        ));
    }
}
