use super::*;
use crate::runtime::timeout;
use compio::buf::BufResult;
use compio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use compio::net::TcpListener;
use futures_channel::oneshot;
use prost::{Message as _, Name as _};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;
use ycoding_moq::{Carrier, Incoming, Listener, Mapping, Options, PublishDoneCode};
use ycoding_protocol::connection::{
    Budgets, Config, Connection, Decision, Direction, EventMetadata,
};
use ycoding_protocol::decode_strict;

const SOURCE: &str = "source-fixture";
const EPOCH: &str = "connection-fixture";
const GUARD: Duration = Duration::from_secs(5);

type RegistrationGate = (oneshot::Sender<()>, oneshot::Receiver<()>);

thread_local! {
    static AFTER_HELLO: std::cell::Cell<Option<RegistrationGate>> = const { std::cell::Cell::new(None) };
}

pub(super) async fn gate_registration_check<T>(connect: impl Future<Output = T>) -> T {
    let mut connect = std::pin::pin!(connect);
    let mut gate = None;
    std::future::poll_fn(|cx| {
        if let Some((entered, release)) = AFTER_HELLO.take() {
            assert!(connect.as_mut().poll(cx).is_pending());
            gate = Some(release);
            entered.send(()).unwrap();
        }
        if let Some(release) = gate.as_mut() {
            std::task::ready!(Pin::new(release).poll(cx)).unwrap();
            gate = None;
        }
        connect.as_mut().poll(cx)
    })
    .await
}

struct Runtime {
    socket: Carrier,
    connection: Connection,
    now: u64,
}

struct Fixture {
    listener: Listener,
    origin: String,
    health: Arc<AtomicUsize>,
    _health_server: compio::runtime::JoinHandle<()>,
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
    async fn hello(socket: Carrier) -> Self {
        let tracks = socket.mapping() == Mapping::Tracks;
        let mut runtime = Self {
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
                        v5::IndexNotice::full_name(),
                    ]),
                    tracks,
                },
                OPERATIONS.clone(),
                0,
            )
            .unwrap(),
            now: 0,
        };
        assert!(runtime.receive().await.is_empty());
        runtime
    }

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
        let health_server = compio::runtime::spawn(async move {
            loop {
                let (mut socket, _) = health.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let BufResult(res, byte) = socket.read_exact([0u8; 1]).await;
                    res.unwrap();
                    request.push(byte[0]);
                }
                count.fetch_add(1, Ordering::SeqCst);
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{document}",
                    document.len()
                );
                let BufResult(res, _) = socket.write_all(response.into_bytes()).await;
                res.unwrap();
            }
        });
        Self {
            listener,
            origin,
            health: served,
            _health_server: health_server,
        }
    }

    async fn connect(&mut self) -> (NativeClient, Runtime) {
        self.connect_with(Options::legacy(limits::CLIENT_FRAME_BYTES))
            .await
    }

    async fn connect_tracks(&mut self) -> (NativeClient, Runtime) {
        self.connect_with(Options::new(limits::CLIENT_FRAME_BYTES))
            .await
    }

    async fn connect_with(&mut self, options: Options) -> (NativeClient, Runtime) {
        let (client, runtime) = futures_util::join!(
            timeout(
                GUARD,
                SharedClient::connect(SharedEndpoint::explicit(&self.origin, None).unwrap())
            ),
            async {
                let request = timeout(GUARD, self.listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
                let socket = request.accept_with_options(options).await.unwrap();
                let mut runtime = Runtime::hello(socket).await;
                runtime.flush();
                runtime
            }
        );
        let native = NativeClient::new(client.unwrap().unwrap(), Cancellation::default());
        (native, runtime)
    }

    async fn established(&mut self) -> (NativeClient, Runtime) {
        let (native, mut runtime) = self.connect().await;
        let (first, ()) = futures_util::join!(next(&native), runtime.accept("sub-1"));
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

async fn accept(
    requests: &async_channel::Receiver<ycoding_moq::TrackRequest>,
    track: &str,
) -> ycoding_moq::TrackPublisher {
    let request = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
    assert_eq!(request.track(), track);
    request.accept(1)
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
    let (stream, ()) = futures_util::join!(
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

#[cfg(unix)]
#[compio::test]
async fn managed_switch_after_ready_waits_for_real_acquisition_and_driver_retirement() {
    use crate::backend::{Backend, BackendError, Spawned};
    use crate::connection::{Lifecycle, LifecycleError, Notice, Selection, State};
    use std::{fs, os::unix::fs::PermissionsExt};

    struct Managed {
        root: PathBuf,
        preparations: AtomicUsize,
    }
    impl Drop for Managed {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
    impl Backend for Managed {
        fn version(&self) -> &str {
            "fixture"
        }
        fn prepare(&self) -> ClientFuture<'_, Result<VerifiedRuntime, BackendError>> {
            Box::pin(async {
                if self.preparations.fetch_add(1, Ordering::SeqCst) != 0 {
                    return Err(BackendError::Spawn);
                }
                Ok(VerifiedRuntime::fixture_at(
                    self.root.join("runtime"),
                    self.version(),
                    "synthetic",
                ))
            })
        }
        fn spawn(&self, _: &VerifiedRuntime) -> Result<Spawned, BackendError> {
            panic!("no private child expected")
        }
    }

    let mut fixture = Fixture::bind().await;
    let root = std::env::temp_dir().join(format!(
        "ycoding-managed-switch-{}-{}",
        std::process::id(),
        fixture.listener.port()
    ));
    fs::create_dir(&root).unwrap();
    let backend = Arc::new(Managed {
        root,
        preparations: AtomicUsize::new(0),
    });
    let paths = json!({"state":backend.root, "serviceFilename":"service.json"});
    let probe = backend.root.join("runtime");
    fs::write(
        &probe,
        format!("#!/bin/sh\n[ \"$#:$1\" = '1:--paths' ] || exit 2\ncat <<'EOF'\n{paths}\nEOF\n"),
    )
    .unwrap();
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        backend.root.join("service.json"),
        json!({
            "id":SOURCE, "version":"fixture", "url":fixture.origin, "password":"fixture", "pid":4242
        })
        .to_string(),
    )
    .unwrap();
    let (states, notices) = async_channel::unbounded();
    let lifecycle = Lifecycle::new(
        backend.clone(),
        Arc::new(NativeClientFactory::new()),
        move |notice| {
            let Notice::State(state) = notice else {
                panic!("cancelled generation was published")
            };
            states.try_send(state).unwrap();
        },
    );
    assert_eq!(notices.recv().await.unwrap(), State::Idle);
    let (first, ()) = futures_util::join!(lifecycle.connect(Selection::default()), async {
        let request = timeout(GUARD, fixture.listener.accept())
            .await
            .unwrap()
            .unwrap();
        assert!(request.token() == Some(b"Basic eWNvZGluZzpmaXh0dXJl".as_slice()));
        let mut runtime =
            Runtime::hello(request.accept(limits::CLIENT_FRAME_BYTES).await.unwrap()).await;
        let (entered, pending) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        AFTER_HELLO.set(Some((entered, gate)));
        runtime.flush();
        assert_eq!(runtime.receive().await, vec![Decision::Established]);
        runtime.flush();
        timeout(GUARD, pending).await.unwrap().unwrap();
        let released = Arc::new(AtomicBool::new(false));
        let closed_after_release = released.clone();
        let peer = compio::runtime::spawn(async move {
            let started = Instant::now();
            let mut pings = 0usize;
            loop {
                match timeout(GUARD, runtime.socket.recv()).await.unwrap() {
                    Incoming::Frame(bytes) => {
                        runtime.now = runtime.now.max(started.elapsed().as_millis() as u64);
                        let token = runtime
                            .connection
                            .admit_incoming(bytes.len() as u64)
                            .unwrap();
                        let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
                        assert!(
                            matches!(
                                frame.body,
                                Some(v5::frame::Body::Control(v5::Control {
                                    kind: Some(v5::control::Kind::Ping(_))
                                }))
                            ),
                            "unexpected frame while waiting for retirement: {frame:?}"
                        );
                        let decisions = runtime
                            .connection
                            .accept_incoming(&token, frame, runtime.now)
                            .unwrap();
                        assert!(
                            decisions.is_empty(),
                            "unexpected decisions while serving keepalive ping: {decisions:?}"
                        );
                        pings += 1;
                        while let Some(prepared) = runtime.connection.prepare_handoff(runtime.now) {
                            let bytes = prepared.frame().encode_to_vec();
                            assert!(matches!(
                                runtime
                                    .connection
                                    .handoff(prepared, bytes.len() as u64, runtime.now)
                                    .unwrap()
                                    .as_slice(),
                                [Decision::Send(_)]
                            ));
                            if !runtime.socket.send(bytes) {
                                assert!(
                                    closed_after_release.load(Ordering::SeqCst),
                                    "carrier send closed before acquisition gate released"
                                );
                                break;
                            }
                        }
                    }
                    Incoming::Closed { code, reason } => {
                        assert!(
                            closed_after_release.load(Ordering::SeqCst),
                            "driver closed before acquisition gate released: code={code:?}, reason={reason:?}"
                        );
                        assert!(
                            pings > 0,
                            "expected keepalive pings while acquisition was gated"
                        );
                        assert_eq!(
                            Incoming::Closed { code, reason },
                            Incoming::Closed {
                                code: Some(1000),
                                reason: String::new()
                            }
                        );
                        break;
                    }
                    other => {
                        panic!("unexpected incoming event while waiting for retirement: {other:?}")
                    }
                }
            }
        });
        let blocked = Err(LifecycleError::NativeRetirement);
        assert_eq!(
            timeout(Duration::from_secs(15), lifecycle.connect(Selection::Own))
                .await
                .unwrap(),
            blocked
        );
        assert_eq!(lifecycle.connect(Selection::Own).await, blocked);
        assert_eq!(backend.preparations.load(Ordering::SeqCst), 1);
        assert!(!release.is_canceled());
        released.store(true, Ordering::SeqCst);
        release.send(()).unwrap();
        timeout(GUARD, peer).await.unwrap().unwrap();
        timeout(GUARD, async {
            while notices.recv().await.unwrap() != State::Idle {}
        })
        .await
        .unwrap();
        assert_eq!(
            lifecycle.connect(Selection::Own).await,
            Err(BackendError::Spawn.into())
        );
    });
    assert_eq!(first, Err(LifecycleError::NativeRetirement));
    assert_eq!(backend.preparations.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.health.load(Ordering::SeqCst), 1);
    lifecycle.shutdown().await.unwrap();
}

#[compio::test]
async fn stream_local_gap_resubscribes_once_on_the_same_transport_and_keeps_sibling_streams() {
    let mut fixture = Fixture::bind().await;
    let (native, mut runtime) = fixture.established().await;
    let mut other = sibling(&native, &mut runtime, "sibling").await;
    runtime.publish("sub-1", "evt-before");
    assert_eq!(event_id(next(&native).await), "evt-before");

    runtime.end("sub-1");
    let (refresh, resubscribed) = futures_util::join!(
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

#[compio::test]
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
    let (refreshes, resubscribed) = futures_util::join!(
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

#[compio::test]
async fn changed_backend_source_ends_the_stream_so_the_lifecycle_retires_the_transport() {
    let mut fixture = Fixture::bind().await;
    let (native, mut runtime) = fixture.established().await;
    runtime.publish_from("sub-1", "evt-foreign", "source-replaced");
    assert_eq!(next(&native).await, Err(ClientError::Unavailable));
    assert_eq!(next(&native).await, Ok(None));
}

#[compio::test]
async fn closed_transport_ends_the_stream_without_a_refresh() {
    let mut fixture = Fixture::bind().await;
    let (native, runtime) = fixture.established().await;
    runtime.socket.close(1012, "fixture closed").await;
    assert_eq!(next(&native).await, Err(ClientError::Unavailable));
    assert_eq!(next(&native).await, Ok(None));
}

fn track_event_frame(
    subscription_id: &str,
    scope: v5::Scope,
    delivery_ordinal: Option<u64>,
    events: Vec<v5::EventRecord>,
) -> Vec<u8> {
    v5::Frame {
        revision: limits::REVISION as u32,
        connection_epoch: Some(EPOCH.into()),
        ledger: Some(v5::LedgerClass::Event as i32),
        delivery_ordinal,
        tiny_consumed_through: None,
        body: Some(v5::frame::Body::EventBatch(v5::EventBatch {
            subscription_id: subscription_id.into(),
            scope,
            source_epoch: SOURCE.into(),
            events,
        })),
    }
    .encode_to_vec()
}

#[compio::test]
async fn refused_index_track_surfaces_a_terminal_error() {
    let mut fixture = Fixture::bind().await;
    let (native, mut runtime) = fixture.connect_tracks().await;
    let requests = runtime.socket.take_track_requests().unwrap();
    let (connected, publisher) = futures_util::join!(next(&native), accept(&requests, "index"));
    assert!(matches!(connected, Ok(Some(ClientEvent::Connected { .. }))));
    publisher.end(PublishDoneCode::Unauthorized, "revoked");
    assert_eq!(next(&native).await, Err(ClientError::IndexRefused));
    assert_eq!(next(&native).await, Ok(None));
}

#[compio::test]
async fn tracks_resubscribe_only_failed_index_or_session_track_and_sync_live_sessions() {
    let mut fixture = Fixture::bind().await;
    let (native, mut runtime) = fixture.connect_tracks().await;
    assert!(native.client.supports_tracks());
    let requests = runtime.socket.take_track_requests().unwrap();

    let (first, index_pub) = futures_util::join!(next(&native), accept(&requests, "index"));
    assert_eq!(
        first,
        Ok(Some(ClientEvent::Connected {
            connection_epoch: "tracks".into(),
            source_epoch: SOURCE.into(),
        }))
    );

    native.set_live_sessions(vec!["ses_a".into(), "ses_b".into()]);
    assert_eq!(native.session_coverage("ses_a"), None);
    assert_eq!(native.session_coverage("ses_b"), None);
    let notice = v5::EventRecord {
        event_id: "idx-1".into(),
        created_ms: 0,
        durable: None,
        event: v5::TypedPayload {
            type_name: v5::IndexNotice::full_name(),
            payload: v5::IndexNotice {
                kind: v5::IndexNoticeKind::IndexNoticeSessionState as i32,
                session_id: Some("ses_a".into()),
                state: Some(v5::IndexSessionState::Running as i32),
                event_type: Some("session.status".into()),
                ..Default::default()
            }
            .encode_to_vec(),
        },
    };
    assert!(index_pub.send(track_event_frame(
        "track-index",
        v5::Scope {
            target: Some(v5::scope::Target::Machine(v5::Empty {})),
        },
        Some(1),
        vec![notice],
    )));

    let (covered, ses_pubs) = futures_util::join!(next(&native), async {
        let first = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
        let first_track = first.track().to_owned();
        let first_pub = first.accept(1);
        let second = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
        let tracks = [first_track, second.track().to_owned()];
        (tracks, first_pub, second.accept(1))
    });
    assert_eq!(
        covered,
        Ok(Some(ClientEvent::SessionResync("ses_a".into())))
    );
    let covered_a = native.session_coverage("ses_a").unwrap();
    assert_eq!(
        next(&native).await,
        Ok(Some(ClientEvent::SessionResync("ses_b".into())))
    );
    let covered_b = native.session_coverage("ses_b").unwrap();
    let delivered = next(&native).await;
    let Ok(Some(ClientEvent::Event(raw))) = delivered else {
        panic!("expected IndexNotice event, got {delivered:?}");
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed["kind"], "INDEX_NOTICE_SESSION_STATE");
    assert_eq!(parsed["session_id"], "ses_a");

    let (tracks, first_pub, second_pub) = ses_pubs;
    let (ses_a_pub, ses_b_pub) = if tracks[0] == "session/ses_a/live" {
        (first_pub, second_pub)
    } else {
        (second_pub, first_pub)
    };
    let mut sorted = tracks.clone();
    sorted.sort();
    assert_eq!(sorted, ["session/ses_a/live", "session/ses_b/live"]);

    ses_a_pub.end(PublishDoneCode::InternalError, "encode failed");
    let (resync_a, ses_a_retry_pub) =
        futures_util::join!(next(&native), accept(&requests, "session/ses_a/live"));
    assert_eq!(
        resync_a,
        Ok(Some(ClientEvent::SessionResync("ses_a".into())))
    );
    assert!(
        native
            .session_coverage("ses_a")
            .is_some_and(|serial| serial != covered_a)
    );
    assert_eq!(native.session_coverage("ses_b"), Some(covered_b));

    let ses_b_event = v5::EventRecord {
        event_id: "evt-b-1".into(),
        created_ms: 0,
        durable: None,
        event: payload(
            "ycoding.v5.PublicEvent",
            json!({"id": "evt-b-1", "created": 0, "sourceEpoch": SOURCE, "type": "models-dev.refreshed", "data": {}}),
        ),
    };
    assert!(ses_b_pub.send(track_event_frame(
        "track-b",
        v5::Scope {
            target: Some(v5::scope::Target::Session("ses_b".into())),
        },
        Some(1),
        vec![ses_b_event],
    )));
    assert_eq!(event_id(next(&native).await), "evt-b-1");

    index_pub.end(PublishDoneCode::TooFarBehind, "slow");
    let (resync_idx, _index_retry_pub) =
        futures_util::join!(next(&native), accept(&requests, "index"));
    assert_eq!(resync_idx, Ok(Some(ClientEvent::IndexResync)));

    native.set_live_sessions(vec!["ses_b".into()]);
    assert_eq!(native.session_coverage("ses_a"), None);
    let ses_b_event_2 = v5::EventRecord {
        event_id: "evt-b-2".into(),
        created_ms: 0,
        durable: None,
        event: payload(
            "ycoding.v5.PublicEvent",
            json!({"id": "evt-b-2", "created": 0, "sourceEpoch": SOURCE, "type": "models-dev.refreshed", "data": {}}),
        ),
    };
    assert!(ses_b_pub.send(track_event_frame(
        "track-b",
        v5::Scope {
            target: Some(v5::scope::Target::Session("ses_b".into())),
        },
        Some(2),
        vec![ses_b_event_2],
    )));
    let (delivered_b2, closed_a) =
        futures_util::join!(next(&native), timeout(GUARD, ses_a_retry_pub.closed()));
    assert_eq!(event_id(delivered_b2), "evt-b-2");
    assert!(
        closed_a.is_ok(),
        "dropping ses_a must unsubscribe its track"
    );
    assert_eq!(fixture.health.load(Ordering::SeqCst), 1);
}

fn index_frame(ordinal: u64, session: &str, event_type: &str) -> Vec<u8> {
    track_event_frame(
        "track-index",
        v5::Scope {
            target: Some(v5::scope::Target::Machine(v5::Empty {})),
        },
        Some(ordinal),
        vec![v5::EventRecord {
            event_id: format!("idx-{ordinal}"),
            created_ms: 0,
            durable: None,
            event: v5::TypedPayload {
                type_name: v5::IndexNotice::full_name(),
                payload: v5::IndexNotice {
                    kind: v5::IndexNoticeKind::IndexNoticeSessionLifecycle as i32,
                    session_id: Some(session.into()),
                    event_type: Some(event_type.into()),
                    ..Default::default()
                }
                .encode_to_vec(),
            },
        }],
    )
}

fn session_frame(subscription: &str, session: &str, ordinal: u64, id: &str) -> Vec<u8> {
    track_event_frame(
        subscription,
        v5::Scope {
            target: Some(v5::scope::Target::Session(session.into())),
        },
        Some(ordinal),
        vec![v5::EventRecord {
            event_id: id.into(),
            created_ms: 0,
            durable: None,
            event: payload(
                "ycoding.v5.PublicEvent",
                json!({"id": id, "created": 0, "sourceEpoch": SOURCE, "type": "models-dev.refreshed", "data": {}}),
            ),
        }],
    )
}

fn notice_type(event: Result<Option<ClientEvent>, ClientError>) -> String {
    let Ok(Some(ClientEvent::Event(event))) = event else {
        panic!("expected an index notice, got {event:?}");
    };
    serde_json::from_str::<Value>(&event).unwrap()["event_type"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn live_pair(
    native: &NativeClient,
    requests: &async_channel::Receiver<ycoding_moq::TrackRequest>,
) -> (ycoding_moq::TrackPublisher, ycoding_moq::TrackPublisher) {
    native.set_live_sessions(vec!["ses_a".into(), "ses_b".into()]);
    let (first, pubs) = futures_util::join!(next(native), async {
        (
            accept(requests, "session/ses_a/live").await,
            accept(requests, "session/ses_b/live").await,
        )
    });
    assert_eq!(first, Ok(Some(ClientEvent::SessionResync("ses_a".into()))));
    assert_eq!(
        next(native).await,
        Ok(Some(ClientEvent::SessionResync("ses_b".into())))
    );
    pubs
}

#[compio::test]
async fn a_restored_session_is_followed_again_and_an_archived_one_is_left_alone() {
    let mut fixture = Fixture::bind().await;
    let (native, mut runtime) = fixture.connect_tracks().await;
    let requests = runtime.socket.take_track_requests().unwrap();
    let (_, index_pub) = futures_util::join!(next(&native), accept(&requests, "index"));
    let (ses_a, ses_b) = live_pair(&native, &requests).await;
    let covered_b = native.session_coverage("ses_b");

    ses_a.end(PublishDoneCode::TrackEnded, "session archived");
    assert_eq!(
        next(&native).await,
        Ok(Some(ClientEvent::SessionEnded("ses_a".into())))
    );

    for (ordinal, session, event_type) in [
        (1, "ses_a", "session.archived.2"),
        (2, "ses_a", "session.updated.1"),
        (3, "ses_c", "session.unarchived.2"),
    ] {
        assert!(index_pub.send(index_frame(ordinal, session, event_type)));
        assert_eq!(notice_type(next(&native).await), event_type);
        assert_eq!(native.session_coverage("ses_a"), None);
    }

    assert!(index_pub.send(index_frame(4, "ses_a", "session.unarchived.2")));
    let (restored, again) =
        futures_util::join!(next(&native), accept(&requests, "session/ses_a/live"));
    assert_eq!(notice_type(restored), "session.unarchived.2");
    assert_eq!(
        next(&native).await,
        Ok(Some(ClientEvent::SessionResync("ses_a".into())))
    );
    assert!(native.session_coverage("ses_a").is_some());
    assert_eq!(native.session_coverage("ses_b"), covered_b);
    assert!(again.send(session_frame("track-a2", "ses_a", 1, "evt-a-after")));
    assert_eq!(event_id(next(&native).await), "evt-a-after");
    assert!(ses_b.send(session_frame("track-b", "ses_b", 1, "evt-b-after")));
    assert_eq!(event_id(next(&native).await), "evt-b-after");
}

#[compio::test]
async fn a_restore_seen_before_the_archived_track_ends_still_replaces_it() {
    let mut fixture = Fixture::bind().await;
    let (native, mut runtime) = fixture.connect_tracks().await;
    let requests = runtime.socket.take_track_requests().unwrap();
    let (_, index_pub) = futures_util::join!(next(&native), accept(&requests, "index"));
    let (ses_a, _ses_b) = live_pair(&native, &requests).await;

    assert!(index_pub.send(index_frame(1, "ses_a", "session.unarchived.2")));
    let (restored, again) =
        futures_util::join!(next(&native), accept(&requests, "session/ses_a/live"));
    assert_eq!(notice_type(restored), "session.unarchived.2");
    assert_eq!(
        next(&native).await,
        Ok(Some(ClientEvent::SessionResync("ses_a".into())))
    );
    assert!(timeout(GUARD, ses_a.closed()).await.is_ok());
    assert!(again.send(session_frame("track-a2", "ses_a", 1, "evt-a-after")));
    assert_eq!(event_id(next(&native).await), "evt-a-after");
}

#[compio::test]
async fn a_resubscribed_index_retries_ended_sessions_once() {
    let mut fixture = Fixture::bind().await;
    let (native, mut runtime) = fixture.connect_tracks().await;
    let requests = runtime.socket.take_track_requests().unwrap();
    let (_, index_pub) = futures_util::join!(next(&native), accept(&requests, "index"));
    let (ses_a, _ses_b) = live_pair(&native, &requests).await;
    ses_a.end(PublishDoneCode::TrackEnded, "session archived");
    assert_eq!(
        next(&native).await,
        Ok(Some(ClientEvent::SessionEnded("ses_a".into())))
    );

    index_pub.end(PublishDoneCode::TooFarBehind, "slow");
    let (resync, _pubs) = futures_util::join!(next(&native), async {
        (
            accept(&requests, "index").await,
            accept(&requests, "session/ses_a/live").await,
        )
    });
    assert_eq!(resync, Ok(Some(ClientEvent::IndexResync)));
    assert_eq!(
        next(&native).await,
        Ok(Some(ClientEvent::SessionResync("ses_a".into())))
    );
}
