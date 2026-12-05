use super::*;
use prost::Message as _;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;
use tokio::time::timeout;
use ycoding_moq::{Carrier, Incoming, Listener};
use ycoding_protocol::connection::{
    Budgets, Config, Connection, Decision, Direction, EventMetadata,
};
use ycoding_protocol::decode_strict;

const SOURCE: &str = "source-fixture";
const EPOCH: &str = "connection-fixture";
const GUARD: Duration = Duration::from_secs(5);

struct Runtime {
    socket: Carrier,
    connection: Connection,
    now: u64,
}

struct Fixture {
    listener: Listener,
    origin: String,
    health: Arc<AtomicUsize>,
}

fn operation(name: &str) -> &'static v5::OperationDescriptor {
    OPERATIONS
        .iter()
        .find(|operation| operation.diagnostic_name == name)
        .unwrap()
}

fn domain(value: Value) -> Domain {
    ycoding_client::from_json(ycoding_schema::parse_json(&value.to_string()).unwrap())
}

fn payload(name: &str, value: Value) -> v5::TypedPayload {
    v5::TypedPayload {
        type_name: name.into(),
        payload: domain_json::encode(name, &domain(value), limits::INLINE_BODY_BYTES as usize)
            .unwrap(),
    }
}

fn global() -> v5::Scope {
    v5::Scope {
        target: Some(v5::scope::Target::Global(v5::Empty {})),
    }
}

impl Runtime {
    async fn receive(&mut self) -> Vec<Decision> {
        let Incoming::Frame(bytes) = timeout(GUARD, self.socket.recv()).await.unwrap() else {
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

    fn flush(&mut self) {
        while let Some(prepared) = self.connection.prepare_handoff(self.now) {
            let bytes = prepared.frame().encode_to_vec();
            assert!(matches!(
                self.connection
                    .handoff(prepared, bytes.len() as u64, self.now)
                    .unwrap()
                    .as_slice(),
                [Decision::Send(_)]
            ));
            assert!(self.socket.send(bytes));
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
            self.flush();
        }
    }

    async fn accept(&mut self, id: &str) {
        let request = self.request("event.subscribe").await;
        let subscribe: v5::EventSubscribeRequest = decode_strict(&request.payload).unwrap();
        assert_eq!(subscribe.scope, global());
        let request_id = request.request_id.clone();
        self.queue(
            v5::LedgerClass::Normal,
            v5::frame::Body::Result(v5::Result {
                request_id: request.request_id,
                operation_id: request.operation_id,
                settlement: operation("event.subscribe").settlement,
                outcome: Some(v5::result::Outcome::Success(payload(
                    &operation("event.subscribe").result_type,
                    json!({"subscription_id": id}),
                ))),
            }),
        );
        self.flush();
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

    fn end(&mut self, id: &str) {
        self.queue(
            v5::LedgerClass::Event,
            v5::frame::Body::StreamEnd(v5::StreamEnd {
                subscription_id: id.into(),
            }),
        );
        self.flush();
    }

    fn publish(&mut self, subscription: &str, id: &str) {
        self.publish_from(subscription, id, SOURCE);
    }

    fn publish_from(&mut self, subscription: &str, id: &str, source: &str) {
        let event = json!({"id": id, "created": 0, "sourceEpoch": source, "type": "models-dev.refreshed", "data": {}});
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
        self.flush();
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

    async fn connect(&mut self) -> (NativeClient, Runtime) {
        let (client, runtime) = tokio::join!(
            timeout(
                GUARD,
                SharedClient::connect(SharedEndpoint::explicit(&self.origin, None).unwrap())
            ),
            async {
                let request = timeout(GUARD, self.listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
                let socket = request.accept(limits::CLIENT_FRAME_BYTES).await.unwrap();
                let mut runtime = Runtime {
                    socket,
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
                runtime.flush();
                runtime
            }
        );
        let native = NativeClient {
            client: client.unwrap().unwrap(),
            lifetime: Cancellation::default(),
            events: Mutex::new(Events::New),
        };
        (native, runtime)
    }

    async fn established(&mut self) -> (NativeClient, Runtime) {
        let (native, mut runtime) = self.connect().await;
        let (first, ()) = tokio::join!(next(&native), runtime.accept("sub-1"));
        assert_eq!(
            first,
            Ok(Some(ClientEvent::Connected {
                connection_epoch: EPOCH.into(),
                source_epoch: SOURCE.into(),
            }))
        );
        (native, runtime)
    }
}

async fn next(native: &NativeClient) -> Result<Option<ClientEvent>, ClientError> {
    timeout(GUARD, native.next_event(Cancellation::default()))
        .await
        .expect("the event stream settles")
}

fn event_id(event: Result<Option<ClientEvent>, ClientError>) -> String {
    let Ok(Some(ClientEvent::Event(event))) = event else {
        panic!("expected a stream event, got {event:?}");
    };
    serde_json::from_str::<Value>(&event).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn sibling(native: &NativeClient, runtime: &mut Runtime, id: &str) -> Subscription {
    let (stream, ()) = tokio::join!(
        native.client.subscribe(
            "event.subscribe",
            Scope::Global,
            domain(json!({"scope":{"global":{}}})),
        ),
        runtime.accept(id)
    );
    let mut stream = stream.unwrap();
    assert!(stream.next().await.unwrap().is_some());
    stream
}

#[tokio::test]
async fn stream_local_gap_resubscribes_once_on_the_same_transport_and_keeps_sibling_streams() {
    let mut fixture = Fixture::bind().await;
    let (native, mut runtime) = fixture.established().await;
    let mut other = sibling(&native, &mut runtime, "sibling").await;
    runtime.publish("sub-1", "evt-before");
    assert_eq!(event_id(next(&native).await), "evt-before");

    runtime.end("sub-1");
    let (refresh, resubscribed) = tokio::join!(
        next(&native),
        timeout(Duration::from_secs(2), runtime.accept("sub-2"))
    );
    assert!(
        resubscribed.is_ok(),
        "a stream-local gap must resubscribe on the live transport, got {refresh:?}"
    );
    assert_eq!(refresh, Ok(Some(ClientEvent::Resync)));

    runtime.publish("sub-2", "evt-after");
    assert_eq!(event_id(next(&native).await), "evt-after");
    runtime.publish("sub-2", "evt-later");
    assert_eq!(event_id(next(&native).await), "evt-later");
    runtime.publish("sibling", "evt-sibling");
    assert!(
        timeout(GUARD, other.next())
            .await
            .unwrap()
            .unwrap()
            .is_some(),
        "the sibling stream stays live"
    );
    assert_eq!(fixture.health.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn exhausted_event_buffer_resubscribes_once_without_retiring_the_transport() {
    let mut fixture = Fixture::bind().await;
    let (native, mut runtime) = fixture.established().await;
    for sequence in 0..=limits::EVENT_BATCH_COUNT {
        runtime.publish("sub-1", &format!("evt-{sequence}"));
    }
    let unsubscribe = runtime.request("event.unsubscribe").await;
    runtime.queue(
        v5::LedgerClass::Normal,
        v5::frame::Body::Result(v5::Result {
            request_id: unsubscribe.request_id,
            operation_id: unsubscribe.operation_id,
            settlement: operation("event.unsubscribe").settlement,
            outcome: Some(v5::result::Outcome::Success(payload(
                &operation("event.unsubscribe").result_type,
                json!({"data": {}}),
            ))),
        }),
    );
    runtime.flush();
    runtime.end("sub-1");
    let (refreshes, resubscribed) = tokio::join!(
        async {
            loop {
                match next(&native).await {
                    Ok(Some(ClientEvent::Event(_))) => {}
                    Ok(Some(ClientEvent::Resync)) => break 1,
                    other => panic!("an exhausted buffer must refresh in place, got {other:?}"),
                }
            }
        },
        timeout(Duration::from_secs(2), runtime.accept("sub-2"))
    );
    assert!(
        resubscribed.is_ok(),
        "an exhausted buffer must resubscribe on the live transport"
    );
    runtime.publish("sub-2", "evt-after");
    assert_eq!(event_id(next(&native).await), "evt-after");
    assert_eq!((refreshes, fixture.health.load(Ordering::SeqCst)), (1, 1));
}

#[tokio::test]
async fn changed_backend_source_ends_the_stream_so_the_lifecycle_retires_the_transport() {
    let mut fixture = Fixture::bind().await;
    let (native, mut runtime) = fixture.established().await;
    runtime.publish_from("sub-1", "evt-foreign", "source-replaced");
    assert_eq!(next(&native).await, Err(ClientError::Unavailable));
    assert_eq!(next(&native).await, Ok(None));
}

#[tokio::test]
async fn closed_transport_ends_the_stream_without_a_refresh() {
    let mut fixture = Fixture::bind().await;
    let (native, runtime) = fixture.established().await;
    runtime.socket.close(1012, "fixture closed").await;
    assert_eq!(next(&native).await, Err(ClientError::Unavailable));
    assert_eq!(next(&native).await, Ok(None));
}
