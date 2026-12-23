use crate::wire;
use compio::time::{sleep, timeout};
use std::{
    collections::{BTreeMap, BTreeSet, hash_map::RandomState},
    future::Future,
    hash::{BuildHasher as _, Hasher as _},
    io,
    pin::Pin,
    task::Poll,
    time::Duration,
};
use ycoding_client::{Client, Domain, Error, Subscription};

const INITIAL_RESUBSCRIBE_BACKOFF: Duration = Duration::from_millis(100);
const MAX_RESUBSCRIBE_BACKOFF: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) enum Feed {
    IndexEvent(Domain),
    SessionEvent {
        session: String,
        event: Domain,
    },
    IndexGap,
    IndexResubscribed,
    SessionCovered(String),
    SessionGap(String),
    SessionResubscribed(String),
    SessionEnded {
        session: String,
        reason: &'static str,
    },
    Lost(&'static str),
    Refused(String),
}

enum SubscribeError {
    TimedOut,
    Client(Error),
}

type PendingSubscription = Pin<Box<dyn Future<Output = Result<Subscription, SubscribeError>>>>;
type PollTask<'a> = Pin<Box<dyn Future<Output = PollOutcome> + 'a>>;

pub(crate) struct EventFeed {
    client: Client,
    index: State,
    live: BTreeMap<String, State>,
    cursor: usize,
}

enum State {
    Live {
        stream: Box<Subscription>,
        consecutive_resyncs: u32,
    },
    Backoff {
        sleep: Pin<Box<dyn Future<Output = ()>>>,
        attempt: u32,
    },
    Subscribing {
        pending: PendingSubscription,
        resubscribe: bool,
        attempt: u32,
    },
    Stopped,
}

enum PollTarget {
    Index,
    Session(String),
}

enum PollOutcome {
    Next(Result<Option<Domain>, Error>),
    Subscribed(Result<Subscription, SubscribeError>),
    RetryDue,
}

fn resubscribe_backoff_with(attempt: u32, entropy: u64) -> Duration {
    let shift = attempt.saturating_sub(1).min(6);
    let millis = INITIAL_RESUBSCRIBE_BACKOFF
        .as_millis()
        .saturating_mul(1u128 << shift);
    let base = Duration::from_millis(millis.min(MAX_RESUBSCRIBE_BACKOFF.as_millis()) as u64);
    let quarter = base.as_nanos() / 4;
    let extra = (quarter.saturating_mul((entropy % 10_001) as u128)) / 10_000;
    base.saturating_add(Duration::from_nanos(
        u64::try_from(extra).unwrap_or(u64::MAX),
    ))
}

fn resubscribe_backoff(attempt: u32) -> Duration {
    let entropy = RandomState::new().build_hasher().finish();
    resubscribe_backoff_with(attempt, entropy)
}

impl EventFeed {
    pub(crate) async fn open(client: &Client) -> io::Result<Self> {
        let index = subscribe_index(client.clone())
            .await
            .map_err(|error| match error {
                SubscribeError::TimedOut => {
                    io::Error::new(io::ErrorKind::TimedOut, "event subscription timed out")
                }
                SubscribeError::Client(error) if error.track_terminal() => {
                    io::Error::new(io::ErrorKind::PermissionDenied, error.to_string())
                }
                SubscribeError::Client(error) if connection_retired(&error) => {
                    io::Error::new(io::ErrorKind::ConnectionAborted, error.to_string())
                }
                SubscribeError::Client(error) => {
                    io::Error::other(format!("could not subscribe to index events: {error}"))
                }
            })?;
        Ok(Self {
            client: client.clone(),
            index: State::Live {
                stream: Box::new(index),
                consecutive_resyncs: 0,
            },
            live: BTreeMap::new(),
            cursor: 0,
        })
    }

    pub(crate) fn set_sessions(&mut self, desired: BTreeSet<String>) {
        self.live.retain(|id, _| desired.contains(id));
        for id in desired {
            if self.live.contains_key(&id) {
                continue;
            }
            self.live.insert(
                id.clone(),
                State::Subscribing {
                    pending: Box::pin(subscribe_session(self.client.clone(), id)),
                    resubscribe: false,
                    attempt: 0,
                },
            );
        }
    }

    pub(crate) fn covers_index(&self) -> bool {
        matches!(self.index, State::Live { .. })
    }

    pub(crate) fn covers_session(&self, id: &str) -> bool {
        matches!(self.live.get(id), Some(State::Live { .. }))
    }

    pub(crate) async fn next(&mut self) -> Feed {
        loop {
            let (target, outcome, selected, count) = {
                let mut tasks: Vec<(PollTarget, PollTask<'_>)> =
                    Vec::with_capacity(1 + self.live.len());
                if let Some(task) = poll_state(&mut self.index) {
                    tasks.push((PollTarget::Index, task));
                }
                for (id, state) in &mut self.live {
                    if let Some(task) = poll_state(state) {
                        tasks.push((PollTarget::Session(id.clone()), task));
                    }
                }
                if tasks.is_empty() {
                    return Feed::Lost("event feed stopped");
                }
                let count = tasks.len();
                let start = self.cursor % count;
                let (selected, outcome) = std::future::poll_fn(|cx| {
                    for offset in 0..count {
                        let index = (start + offset) % count;
                        if let Poll::Ready(outcome) = tasks[index].1.as_mut().poll(cx) {
                            return Poll::Ready((index, outcome));
                        }
                    }
                    Poll::Pending
                })
                .await;
                let target = tasks.swap_remove(selected).0;
                (target, outcome, selected, count)
            };
            self.cursor = (selected + 1) % count;
            match (target, outcome) {
                (PollTarget::Index, PollOutcome::Next(result)) => match result {
                    Ok(Some(event)) => {
                        if let State::Live {
                            consecutive_resyncs,
                            ..
                        } = &mut self.index
                        {
                            *consecutive_resyncs = 0;
                        }
                        return Feed::IndexEvent(event);
                    }
                    Err(error) if error.source_changed() => {
                        self.index = State::Stopped;
                        return Feed::Lost("runtime source changed");
                    }
                    Err(error) if error.track_terminal() => {
                        self.index = State::Stopped;
                        return Feed::Refused(error.to_string());
                    }
                    Ok(None)
                    | Err(
                        Error::ResyncRequired(_) | Error::StreamInterrupted | Error::Transport(_),
                    ) => {
                        let client = self.client.clone();
                        self.index = resubscribe(&self.index, || subscribe_index(client));
                        return Feed::IndexGap;
                    }
                    Err(_) => {
                        self.index = State::Stopped;
                        return Feed::Lost("event stream failed");
                    }
                },
                (PollTarget::Index, PollOutcome::RetryDue) => {
                    let attempt = match std::mem::replace(&mut self.index, State::Stopped) {
                        State::Backoff { attempt, .. } => attempt,
                        _ => 1,
                    };
                    self.index = State::Subscribing {
                        pending: Box::pin(subscribe_index(self.client.clone())),
                        resubscribe: true,
                        attempt,
                    };
                }
                (PollTarget::Index, PollOutcome::Subscribed(result)) => {
                    let (resubscribe, attempt) =
                        match std::mem::replace(&mut self.index, State::Stopped) {
                            State::Subscribing {
                                resubscribe,
                                attempt,
                                ..
                            } => (resubscribe, attempt),
                            _ => (false, 0),
                        };
                    match result {
                        Ok(stream) => {
                            self.index = State::Live {
                                stream: Box::new(stream),
                                consecutive_resyncs: attempt,
                            };
                            if resubscribe {
                                return Feed::IndexResubscribed;
                            }
                        }
                        Err(SubscribeError::Client(error)) if error.source_changed() => {
                            return Feed::Lost("runtime source changed");
                        }
                        Err(SubscribeError::Client(error)) if error.track_terminal() => {
                            return Feed::Refused(error.to_string());
                        }
                        Err(SubscribeError::Client(error)) if connection_retired(&error) => {
                            return Feed::Lost("connection closed");
                        }
                        Err(_) => self.index = backoff(attempt),
                    }
                }
                (PollTarget::Session(id), PollOutcome::Next(result)) => match result {
                    Ok(Some(event)) => {
                        if let Some(State::Live {
                            consecutive_resyncs,
                            ..
                        }) = self.live.get_mut(&id)
                        {
                            *consecutive_resyncs = 0;
                        }
                        return Feed::SessionEvent { session: id, event };
                    }
                    Ok(None) => {
                        self.live.insert(id.clone(), State::Stopped);
                        return Feed::SessionEnded {
                            session: id,
                            reason: "track ended",
                        };
                    }
                    Err(error) if error.source_changed() => {
                        self.live.insert(id, State::Stopped);
                        return Feed::Lost("runtime source changed");
                    }
                    Err(error @ Error::ResyncRequired(reason)) if error.track_terminal() => {
                        self.live.insert(id.clone(), State::Stopped);
                        return Feed::SessionEnded {
                            session: id,
                            reason,
                        };
                    }
                    Err(
                        Error::ResyncRequired(_) | Error::StreamInterrupted | Error::Transport(_),
                    ) => {
                        let client = self.client.clone();
                        let session = id.clone();
                        let next = match self.live.get(&id) {
                            Some(state) => {
                                resubscribe(state, || subscribe_session(client, session))
                            }
                            None => continue,
                        };
                        self.live.insert(id.clone(), next);
                        return Feed::SessionGap(id);
                    }
                    Err(_) => {
                        self.live.insert(id.clone(), State::Stopped);
                        return Feed::SessionEnded {
                            session: id,
                            reason: "session event stream failed",
                        };
                    }
                },
                (PollTarget::Session(id), PollOutcome::RetryDue) => {
                    let attempt = match self.live.remove(&id) {
                        Some(State::Backoff { attempt, .. }) => attempt,
                        _ => 1,
                    };
                    self.live.insert(
                        id.clone(),
                        State::Subscribing {
                            pending: Box::pin(subscribe_session(self.client.clone(), id)),
                            resubscribe: true,
                            attempt,
                        },
                    );
                }
                (PollTarget::Session(id), PollOutcome::Subscribed(result)) => {
                    let (resubscribe, attempt) = match self.live.remove(&id) {
                        Some(State::Subscribing {
                            resubscribe,
                            attempt,
                            ..
                        }) => (resubscribe, attempt),
                        _ => (false, 0),
                    };
                    match result {
                        Ok(stream) => {
                            self.live.insert(
                                id.clone(),
                                State::Live {
                                    stream: Box::new(stream),
                                    consecutive_resyncs: attempt,
                                },
                            );
                            if resubscribe {
                                return Feed::SessionResubscribed(id);
                            }
                            return Feed::SessionCovered(id);
                        }
                        Err(SubscribeError::Client(error)) if error.source_changed() => {
                            self.live.insert(id, State::Stopped);
                            return Feed::Lost("runtime source changed");
                        }
                        Err(SubscribeError::Client(error)) if connection_retired(&error) => {
                            self.live.insert(id, State::Stopped);
                            return Feed::Lost("connection closed");
                        }
                        Err(SubscribeError::Client(error)) if error.track_terminal() => {
                            let reason = match error {
                                Error::ResyncRequired(reason) => reason,
                                _ => "Session event subscription refused",
                            };
                            self.live.insert(id.clone(), State::Stopped);
                            return Feed::SessionEnded {
                                session: id,
                                reason,
                            };
                        }
                        Err(SubscribeError::Client(Error::Domain(reason))) => {
                            self.live.insert(id.clone(), State::Stopped);
                            return Feed::SessionEnded {
                                session: id,
                                reason,
                            };
                        }
                        Err(_) => {
                            self.live.insert(id, backoff(attempt));
                        }
                    }
                }
            }
        }
    }
}

fn poll_state(state: &mut State) -> Option<PollTask<'_>> {
    match state {
        State::Live { stream, .. } => {
            Some(Box::pin(
                async move { PollOutcome::Next(stream.next().await) },
            ))
        }
        State::Backoff { sleep, .. } => Some(Box::pin(async move {
            sleep.as_mut().await;
            PollOutcome::RetryDue
        })),
        State::Subscribing { pending, .. } => Some(Box::pin(async move {
            PollOutcome::Subscribed(pending.as_mut().await)
        })),
        State::Stopped => None,
    }
}

/// A failed track subscribes again at once; repeated failures without a delivered event back off.
fn resubscribe<F>(state: &State, subscribe: impl FnOnce() -> F) -> State
where
    F: Future<Output = Result<Subscription, SubscribeError>> + 'static,
{
    let consecutive = match state {
        State::Live {
            consecutive_resyncs,
            ..
        } => *consecutive_resyncs,
        _ => 0,
    };
    let attempt = consecutive.saturating_add(1);
    if consecutive == 0 {
        State::Subscribing {
            pending: Box::pin(subscribe()),
            resubscribe: true,
            attempt,
        }
    } else {
        State::Backoff {
            sleep: Box::pin(sleep(resubscribe_backoff(consecutive))),
            attempt,
        }
    }
}

fn backoff(attempt: u32) -> State {
    let attempt = attempt.saturating_add(1);
    State::Backoff {
        sleep: Box::pin(sleep(resubscribe_backoff(attempt))),
        attempt,
    }
}

/// Errors that mean the client's connection itself is gone; every other subscription failure
/// is scoped to that one track and retried on the same connection.
fn connection_retired(error: &Error) -> bool {
    use ycoding_protocol::connection::ProtocolError;
    matches!(
        error,
        Error::Unsent
            | Error::Authentication
            | Error::Protocol(ProtocolError::Closed | ProtocolError::Epoch)
            | Error::RequestRejected(ProtocolError::Closed | ProtocolError::Epoch)
    )
}

async fn subscribe_index(client: Client) -> Result<Subscription, SubscribeError> {
    timeout(wire::READ_TIMEOUT, client.subscribe_index())
        .await
        .map_err(|_| SubscribeError::TimedOut)?
        .map_err(SubscribeError::Client)
}

async fn subscribe_session(
    client: Client,
    session: String,
) -> Result<Subscription, SubscribeError> {
    timeout(wire::READ_TIMEOUT, client.subscribe_session(session))
        .await
        .map_err(|_| SubscribeError::TimedOut)?
        .map_err(SubscribeError::Client)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use compio::{
        BufResult,
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
    };
    use futures_util::{FutureExt as _, select};
    use prost::{Message as _, Name as _};
    use serde_json::{Value, json};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use ycoding_client::Endpoint;
    use ycoding_moq::{Carrier, Incoming, Listener, Mapping, Options, PublishDoneCode};
    use ycoding_protocol::{
        OPERATIONS,
        connection::{Budgets, Config, Connection, Decision, Direction, EventMetadata},
        decode_strict, domain_json, limits, v5,
    };

    const SOURCE: &str = "source-fixture";
    const EPOCH: &str = "connection-fixture";
    const GUARD: Duration = Duration::from_secs(5);

    pub(crate) struct Runtime {
        socket: Option<Carrier>,
        connection: Connection,
        now: u64,
    }

    pub(crate) struct Fixture {
        listener: Listener,
        origin: String,
        health: Arc<AtomicUsize>,
        options: Options,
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

        async fn reject(&mut self, request: v5::Request, name: &str) {
            let body = v5::frame::Body::Result(v5::Result {
                request_id: request.request_id,
                operation_id: request.operation_id,
                settlement: operation(name).settlement,
                outcome: Some(v5::result::Outcome::Error(payload(
                    "ycoding.v5.InvalidRequestError",
                    json!({"_tag": "InvalidRequestError", "message": "fixture rejection"}),
                ))),
            });
            self.queue(v5::LedgerClass::Normal, body);
            self.flush().await;
        }

        async fn accept_scope(&mut self, id: &str, expected: v5::Scope) {
            let request = self.request("event.subscribe").await;
            let subscribe: v5::EventSubscribeRequest = decode_strict(&request.payload).unwrap();
            assert_eq!(subscribe.scope, expected);
            let request_id = request.request_id.clone();
            self.reply(request, "event.subscribe", json!({"subscription_id": id}))
                .await;
            self.connection
                .accept_subscription(
                    &request_id,
                    id.into(),
                    expected,
                    self.now,
                    Direction::Send,
                    None,
                )
                .unwrap();
        }

        async fn accept(&mut self, id: &str) {
            self.accept_scope(id, global()).await;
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

        async fn publish_scope(&mut self, subscription: &str, scope: v5::Scope, id: &str) {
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
                        scope,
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

        async fn publish(&mut self, subscription: &str, id: &str) {
            self.publish_scope(subscription, global(), id).await;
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
        async fn bind_with(options: Options) -> Self {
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
            compio::runtime::spawn(async move {
                loop {
                    let (mut socket, _) = health.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        let BufResult(res, byte) = socket.read_exact([0u8; 1]).await;
                        res.unwrap();
                        request.push(byte[0]);
                    }
                    assert!(request.starts_with(b"GET /api/health HTTP/1.1\r\n"));
                    count.fetch_add(1, Ordering::SeqCst);
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{document}",
                        document.len()
                    );
                    socket.write_all(response).await.0.unwrap();
                }
            })
            .detach();
            Self {
                listener,
                origin,
                health: served,
                options,
            }
        }

        pub(crate) async fn bind() -> Self {
            Self::bind_with(Options::new(limits::CLIENT_FRAME_BYTES)).await
        }

        async fn bind_legacy() -> Self {
            Self::bind_with(Options::legacy(limits::CLIENT_FRAME_BYTES)).await
        }

        pub(crate) async fn connect(&mut self) -> (Client, Runtime) {
            let options = self.options;
            let (client, runtime) = futures_util::join!(
                timeout(
                    GUARD,
                    Client::connect(Endpoint::explicit(&self.origin, None).unwrap())
                ),
                async {
                    let request = timeout(GUARD, self.listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                    let socket = request.accept_with_options(options).await.unwrap();
                    let tracks = socket.mapping() == Mapping::Tracks;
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
                                    "ycoding.v5.IndexNotice".into(),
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
                    runtime.flush().await;
                    runtime
                }
            );
            (client.unwrap().unwrap(), runtime)
        }

        async fn subscribe_legacy(&mut self, id: &str) -> (Client, Runtime, EventFeed) {
            let (client, mut runtime) = self.connect().await;
            let (feed, ()) = futures_util::join!(EventFeed::open(&client), runtime.accept(id));
            let mut feed = feed.unwrap();
            assert_eq!(index_event_type(next(&mut feed).await), "server.connected");
            (client, runtime, feed)
        }
    }

    async fn open_legacy() -> (EventFeed, Runtime) {
        let (_, runtime, feed) = Fixture::bind_legacy().await.subscribe_legacy("sub-1").await;
        (feed, runtime)
    }

    async fn next(feed: &mut EventFeed) -> Feed {
        timeout(GUARD, async {
            loop {
                match feed.next().await {
                    Feed::IndexGap | Feed::SessionCovered(_) | Feed::SessionGap(_) => {}
                    other => return other,
                }
            }
        })
        .await
        .unwrap()
    }

    async fn resubscription(feed: &mut EventFeed, runtime: &mut Runtime, id: &str) -> Feed {
        assert!(matches!(
            timeout(GUARD, feed.next()).await.unwrap(),
            Feed::IndexGap
        ));
        assert!(!feed.covers_index());
        let serve = runtime.accept(id).fuse();
        let mut serve = std::pin::pin!(serve);
        select! {
            outcome = feed.next().fuse() => outcome,
            () = serve => next(feed).await,
        }
    }

    fn index_event_type(feed: Feed) -> String {
        let Feed::IndexEvent(event) = feed else {
            panic!("expected an index event, got {feed:?}");
        };
        wire::decode(event).unwrap()["type"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn index_event_id(feed: Feed) -> String {
        let Feed::IndexEvent(event) = feed else {
            panic!("expected an index event, got {feed:?}");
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

    fn machine() -> v5::Scope {
        v5::Scope {
            target: Some(v5::scope::Target::Machine(v5::Empty {})),
        }
    }

    fn session_scope(id: &str) -> v5::Scope {
        v5::Scope {
            target: Some(v5::scope::Target::Session(id.into())),
        }
    }

    fn track_event_frame(
        subscription_id: &str,
        scope: v5::Scope,
        source_epoch: &str,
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
                source_epoch: source_epoch.into(),
                events,
            })),
        }
        .encode_to_vec()
    }

    fn index_notice_record(id: &str, session: &str) -> v5::EventRecord {
        v5::EventRecord {
            event_id: id.into(),
            created_ms: 100,
            durable: None,
            event: v5::TypedPayload {
                type_name: v5::IndexNotice::full_name(),
                payload: v5::IndexNotice {
                    kind: v5::IndexNoticeKind::IndexNoticeSessionState as i32,
                    session_id: Some(session.into()),
                    state: Some(v5::IndexSessionState::Running as i32),
                    event_type: Some("session.execution.started.1".into()),
                    ..Default::default()
                }
                .encode_to_vec(),
            },
        }
    }

    fn session_event_record(id: &str, session: &str, seq: u64) -> v5::EventRecord {
        let event = json!({
            "id": id,
            "created": 100,
            "sourceEpoch": SOURCE,
            "type": "session.execution.started",
            "durable": {"aggregateID": session, "seq": seq, "version": 1},
            "data": {"sessionID": session}
        });
        v5::EventRecord {
            event_id: id.into(),
            created_ms: 100,
            durable: Some(v5::DurablePosition {
                aggregate_id: session.into(),
                sequence: seq,
                version: 1,
            }),
            event: payload("ycoding.v5.PublicEvent", event),
        }
    }

    #[compio::test]
    async fn tracks_session_publish_done_resubscribes_only_that_track_while_index_and_sibling_deliver()
     {
        let mut fixture = Fixture::bind().await;
        let (client, mut runtime) = fixture.connect().await;
        assert!(client.supports_tracks());
        let requests = runtime.socket().take_track_requests().unwrap();

        let (feed, index_pub) = futures_util::join!(EventFeed::open(&client), async {
            let index_req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(index_req.track(), "index");
            index_req.accept(1)
        });
        let mut feed = feed.unwrap();

        feed.set_sessions(BTreeSet::from(["ses_a".into(), "ses_b".into()]));

        let mut session_pubs = BTreeMap::new();
        let (first_feed, ()) = futures_util::join!(next(&mut feed), async {
            while session_pubs.len() < 2 {
                let req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
                let name = req.track().to_owned();
                session_pubs.insert(name, req.accept(1));
            }
            assert!(index_pub.send(track_event_frame(
                "track:index",
                machine(),
                SOURCE,
                Some(1),
                vec![index_notice_record("idx-1", "ses_a")],
            )));
        });
        let Feed::IndexEvent(notice) = first_feed else {
            panic!("expected IndexEvent, got {first_feed:?}");
        };
        let decoded = wire::decode(notice).unwrap();
        assert_eq!(decoded["kind"], "INDEX_NOTICE_SESSION_STATE");
        assert_eq!(decoded["session_id"], "ses_a");

        let ses_a_pub = session_pubs.remove("session/ses_a/live").unwrap();
        let ses_b_pub = session_pubs.remove("session/ses_b/live").unwrap();

        ses_a_pub.end(
            PublishDoneCode::InternalError,
            "event exceeds transfer bound",
        );

        let (outcome, retry_pub) = futures_util::join!(next(&mut feed), async {
            let req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(req.track(), "session/ses_a/live");
            req.accept(1)
        });
        assert!(
            matches!(outcome, Feed::SessionResubscribed(ref id) if id == "ses_a"),
            "expected SessionResubscribed(ses_a), got {outcome:?}"
        );

        assert!(ses_b_pub.send(track_event_frame(
            "track:session/ses_b/live",
            session_scope("ses_b"),
            SOURCE,
            Some(1),
            vec![session_event_record("evt-b-1", "ses_b", 1)],
        )));
        let sibling = next(&mut feed).await;
        let Feed::SessionEvent { session, event } = sibling else {
            panic!("expected sibling SessionEvent, got {sibling:?}");
        };
        assert_eq!(session, "ses_b");
        assert_eq!(wire::decode(event).unwrap()["id"], "evt-b-1");

        assert!(retry_pub.send(track_event_frame(
            "track:session/ses_a/live",
            session_scope("ses_a"),
            SOURCE,
            Some(1),
            vec![session_event_record("evt-a-after", "ses_a", 2)],
        )));
        let recovered = next(&mut feed).await;
        let Feed::SessionEvent { session, event } = recovered else {
            panic!("expected recovered SessionEvent, got {recovered:?}");
        };
        assert_eq!(session, "ses_a");
        assert_eq!(wire::decode(event).unwrap()["id"], "evt-a-after");

        index_pub.end(PublishDoneCode::TooFarBehind, "slow index");
        assert!(matches!(
            timeout(GUARD, feed.next()).await.unwrap(),
            Feed::IndexGap
        ));
        assert!(!feed.covers_index());
        let (index_outcome, index_retry) = futures_util::join!(next(&mut feed), async {
            let req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(req.track(), "index");
            req.accept(1)
        });
        assert!(
            matches!(index_outcome, Feed::IndexResubscribed),
            "expected IndexResubscribed, got {index_outcome:?}"
        );
        assert!(feed.covers_index());

        assert!(index_retry.send(track_event_frame(
            "track:index",
            machine(),
            SOURCE,
            Some(1),
            vec![index_notice_record("idx-2", "ses_b")],
        )));
        let after_index = next(&mut feed).await;
        let Feed::IndexEvent(notice) = after_index else {
            panic!("expected IndexEvent after resubscribe, got {after_index:?}");
        };
        assert_eq!(wire::decode(notice).unwrap()["session_id"], "ses_b");
        assert_eq!(fixture.health.load(Ordering::SeqCst), 1);
    }

    #[compio::test]
    async fn session_coverage_precedes_events_and_is_revoked_on_a_gap() {
        let mut fixture = Fixture::bind().await;
        let (client, mut runtime) = fixture.connect().await;
        let requests = runtime.socket().take_track_requests().unwrap();
        let (feed, _index) = futures_util::join!(EventFeed::open(&client), async {
            requests.recv().await.unwrap().accept(1)
        });
        let mut feed = feed.unwrap();
        feed.set_sessions(BTreeSet::from(["ses_covered".into()]));
        assert!(!feed.covers_session("ses_covered"));

        let (covered, publisher) = futures_util::join!(timeout(GUARD, feed.next()), async {
            let request = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(request.track(), "session/ses_covered/live");
            let publisher = request.accept(1);
            assert!(publisher.send(track_event_frame(
                "track:session/ses_covered/live",
                session_scope("ses_covered"),
                SOURCE,
                Some(1),
                vec![session_event_record("evt-first", "ses_covered", 1)],
            )));
            publisher
        });
        assert!(matches!(covered.unwrap(), Feed::SessionCovered(id) if id == "ses_covered"));
        assert!(feed.covers_session("ses_covered"));
        assert!(matches!(next(&mut feed).await, Feed::SessionEvent { .. }));

        publisher.end(PublishDoneCode::TooFarBehind, "test gap");
        let gap = timeout(GUARD, feed.next()).await.unwrap();
        assert!(matches!(gap, Feed::SessionGap(id) if id == "ses_covered"));
        assert!(!feed.covers_session("ses_covered"));
    }

    #[compio::test]
    async fn set_sessions_subscribes_new_sessions_and_drops_removed_sessions() {
        let mut fixture = Fixture::bind().await;
        let (client, mut runtime) = fixture.connect().await;
        let requests = runtime.socket().take_track_requests().unwrap();

        let (feed, _index_pub) = futures_util::join!(EventFeed::open(&client), async {
            let index_req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(index_req.track(), "index");
            index_req.accept(1)
        });
        let mut feed = feed.unwrap();

        feed.set_sessions(BTreeSet::from(["ses_a".into()]));
        let (first, ses_a_pub) = futures_util::join!(next(&mut feed), async {
            let req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(req.track(), "session/ses_a/live");
            let publisher = req.accept(1);
            assert!(publisher.send(track_event_frame(
                "track:session/ses_a/live",
                session_scope("ses_a"),
                SOURCE,
                Some(1),
                vec![session_event_record("evt-a-1", "ses_a", 1)],
            )));
            publisher
        });
        assert!(matches!(first, Feed::SessionEvent { ref session, .. } if session == "ses_a"));

        feed.set_sessions(BTreeSet::from(["ses_b".into()]));
        timeout(GUARD, ses_a_pub.closed()).await.unwrap();

        let (second, ses_b_pub) = futures_util::join!(next(&mut feed), async {
            let req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(req.track(), "session/ses_b/live");
            let publisher = req.accept(1);
            assert!(publisher.send(track_event_frame(
                "track:session/ses_b/live",
                session_scope("ses_b"),
                SOURCE,
                Some(1),
                vec![session_event_record("evt-b-1", "ses_b", 1)],
            )));
            publisher
        });
        let Feed::SessionEvent { session, event } = second else {
            panic!("expected SessionEvent for ses_b, got {second:?}");
        };
        assert_eq!(session, "ses_b");
        assert_eq!(wire::decode(event).unwrap()["id"], "evt-b-1");

        feed.set_sessions(BTreeSet::new());
        timeout(GUARD, ses_b_pub.closed()).await.unwrap();
    }

    #[compio::test]
    async fn source_epoch_mismatch_on_track_is_reported_as_lost() {
        let mut fixture = Fixture::bind().await;
        let (client, mut runtime) = fixture.connect().await;
        let requests = runtime.socket().take_track_requests().unwrap();

        let (feed, index_pub) = futures_util::join!(EventFeed::open(&client), async {
            let index_req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(index_req.track(), "index");
            index_req.accept(1)
        });
        let mut feed = feed.unwrap();

        assert!(index_pub.send(track_event_frame(
            "track:index",
            machine(),
            "source-replaced",
            Some(1),
            vec![index_notice_record("idx-wrong", "ses_a")],
        )));
        assert!(matches!(
            next(&mut feed).await,
            Feed::Lost("runtime source changed")
        ));
    }

    #[compio::test]
    async fn legacy_fallback_uses_global_and_session_subscriptions() {
        let mut fixture = Fixture::bind_legacy().await;
        let (client, mut runtime, mut feed) = fixture.subscribe_legacy("sub-global").await;
        assert!(!client.supports_tracks());

        feed.set_sessions(BTreeSet::from(["ses_legacy".into()]));
        let (connected, ()) = futures_util::join!(next(&mut feed), async {
            runtime
                .accept_scope("sub-session", session_scope("ses_legacy"))
                .await;
        });
        let Feed::SessionEvent { session, event } = connected else {
            panic!("expected legacy SessionEvent, got {connected:?}");
        };
        assert_eq!(session, "ses_legacy");
        assert_eq!(wire::decode(event).unwrap()["type"], "server.connected");

        runtime.publish("sub-global", "evt-global").await;
        assert_eq!(index_event_id(next(&mut feed).await), "evt-global");

        runtime
            .publish_scope("sub-session", session_scope("ses_legacy"), "evt-session")
            .await;
        let Feed::SessionEvent { session, event } = next(&mut feed).await else {
            panic!("expected SessionEvent");
        };
        assert_eq!(session, "ses_legacy");
        assert_eq!(wire::decode(event).unwrap()["id"], "evt-session");
    }

    #[compio::test]
    async fn runtime_stream_end_resubscribes_once_on_the_same_connection() {
        let (mut feed, mut runtime) = open_legacy().await;
        runtime.publish("sub-1", "evt-before").await;
        assert_eq!(index_event_id(next(&mut feed).await), "evt-before");

        runtime.end("sub-1").await;
        let outcome = resubscription(&mut feed, &mut runtime, "sub-2").await;
        assert!(
            matches!(outcome, Feed::IndexResubscribed),
            "a runtime stream end must resubscribe on the live connection, got {outcome:?}"
        );
        assert_eq!(index_event_type(next(&mut feed).await), "server.connected");
        runtime.publish("sub-2", "evt-after").await;
        assert_eq!(index_event_id(next(&mut feed).await), "evt-after");
        runtime.publish("sub-2", "evt-later").await;
        assert_eq!(index_event_id(next(&mut feed).await), "evt-later");
    }

    #[compio::test]
    async fn stalled_consumer_overflow_resubscribes_without_reconnecting() {
        let (mut feed, mut runtime) = open_legacy().await;
        for sequence in 0..=limits::EVENT_BATCH_COUNT {
            runtime.publish("sub-1", &format!("evt-{sequence}")).await;
        }
        runtime.unsubscribed("sub-1").await;
        let outcome = resubscription(&mut feed, &mut runtime, "sub-2").await;
        assert!(
            matches!(outcome, Feed::IndexResubscribed),
            "a stalled consumer must resubscribe on the live connection, got {outcome:?}"
        );
        assert_eq!(index_event_type(next(&mut feed).await), "server.connected");
        runtime.publish("sub-2", "evt-after").await;
        assert_eq!(index_event_id(next(&mut feed).await), "evt-after");
    }

    #[compio::test]
    async fn persistent_runtime_overflow_settles_on_the_first_connection() {
        const OVERFLOWS: usize = 5;
        let mut fixture = Fixture::bind_legacy().await;
        let (mut client, mut runtime, mut feed) = fixture.subscribe_legacy("sub-0").await;
        let mut connections = 1;
        let mut resubscriptions = 0;
        for overflow in 1..=OVERFLOWS {
            let current = format!("sub-{}", overflow - 1);
            let replacement = format!("sub-{overflow}");
            runtime.publish(&current, &format!("evt-{overflow}")).await;
            assert_eq!(
                index_event_id(next(&mut feed).await),
                format!("evt-{overflow}")
            );
            runtime.end(&current).await;
            match resubscription(&mut feed, &mut runtime, &replacement).await {
                Feed::IndexResubscribed => {
                    resubscriptions += 1;
                    assert_eq!(index_event_type(next(&mut feed).await), "server.connected");
                }
                Feed::Lost(_) => {
                    let _ = client.shutdown().await;
                    (client, runtime, feed) = fixture.subscribe_legacy(&replacement).await;
                    connections += 1;
                }
                outcome => panic!("unexpected outcome {outcome:?}"),
            }
        }
        let last = format!("sub-{OVERFLOWS}");
        runtime.publish(&last, "evt-settled").await;
        assert_eq!(index_event_id(next(&mut feed).await), "evt-settled");
        runtime.publish(&last, "evt-steady").await;
        assert_eq!(index_event_id(next(&mut feed).await), "evt-steady");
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

    #[compio::test]
    async fn refused_index_resubscription_stops_without_reconnecting() {
        let mut fixture = Fixture::bind_legacy().await;
        let (_client, mut runtime, mut feed) = fixture.subscribe_legacy("sub-1").await;
        runtime.end("sub-1").await;
        let (outcome, ()) = futures_util::join!(next(&mut feed), async {
            let request = runtime.request("event.subscribe").await;
            runtime.reject(request, "event.subscribe").await;
        });
        assert!(
            matches!(&outcome, Feed::Refused(message) if message.contains("fixture rejection")),
            "expected the typed refusal, got {outcome:?}"
        );
        assert_eq!(fixture.health.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn only_a_retired_connection_or_source_change_loses_the_feed() {
        use ycoding_protocol::connection::ProtocolError;
        for error in [
            Error::Transport("MoQ track subscribe timed out"),
            Error::Transport("MoQ track subscribe failed"),
            Error::StreamInterrupted,
            Error::Unknown,
            Error::RequestRejected(ProtocolError::Limit),
            Error::ResyncRequired("track stalled"),
        ] {
            assert!(
                !connection_retired(&error),
                "{error:?} is scoped to one subscription"
            );
        }
        for error in [
            Error::Unsent,
            Error::Protocol(ProtocolError::Closed),
            Error::RequestRejected(ProtocolError::Epoch),
        ] {
            assert!(
                connection_retired(&error),
                "{error:?} retires the connection"
            );
        }
    }

    #[test]
    fn resubscribe_backoff_adds_bounded_jitter() {
        let min = resubscribe_backoff_with(1, 0);
        let max = resubscribe_backoff_with(1, 10_000);
        assert_eq!(min, INITIAL_RESUBSCRIBE_BACKOFF);
        assert_eq!(
            max,
            INITIAL_RESUBSCRIBE_BACKOFF + INITIAL_RESUBSCRIBE_BACKOFF / 4
        );
        let capped_min = resubscribe_backoff_with(20, 0);
        let capped_max = resubscribe_backoff_with(20, 10_000);
        assert_eq!(capped_min, MAX_RESUBSCRIBE_BACKOFF);
        assert_eq!(
            capped_max,
            MAX_RESUBSCRIBE_BACKOFF + MAX_RESUBSCRIBE_BACKOFF / 4
        );
    }

    #[compio::test]
    async fn closed_transport_is_reported_as_lost() {
        let (mut feed, mut runtime) = open_legacy().await;
        runtime
            .socket
            .take()
            .unwrap()
            .close(0, "fixture closed")
            .await;
        let outcome = next(&mut feed).await;
        assert!(
            matches!(outcome, Feed::Lost("connection closed")),
            "{outcome:?}"
        );
    }

    #[compio::test]
    async fn terminal_and_rejected_session_tracks_stop_resubscribing_and_keep_siblings_live() {
        let mut fixture = Fixture::bind().await;
        let (client, mut runtime) = fixture.connect().await;
        let requests = runtime.socket().take_track_requests().unwrap();

        let (feed, index_pub) = futures_util::join!(EventFeed::open(&client), async {
            let index_req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(index_req.track(), "index");
            index_req.accept(1)
        });
        let mut feed = feed.unwrap();

        let desired = BTreeSet::from([
            "ses_ended".into(),
            "ses_rejected".into(),
            "ses_unauth".into(),
            "ses_live".into(),
        ]);
        feed.set_sessions(desired.clone());

        let mut pubs = BTreeMap::new();
        let (ended_outcome, ()) = futures_util::join!(next(&mut feed), async {
            while pubs.len() < 3 {
                let req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
                match req.track() {
                    "session/ses_rejected/live" => {
                        req.reject(ycoding_moq::REQUEST_ERROR_DOES_NOT_EXIST, "missing");
                    }
                    name => {
                        pubs.insert(name.to_owned(), req.accept(1));
                    }
                }
            }
        });
        assert!(matches!(
            ended_outcome,
            Feed::SessionEnded { ref session, reason }
                if session == "ses_rejected" && reason == "track does not exist"
        ));

        let ses_ended_pub = pubs.remove("session/ses_ended/live").unwrap();
        let ses_unauth_pub = pubs.remove("session/ses_unauth/live").unwrap();
        let ses_live_pub = pubs.remove("session/ses_live/live").unwrap();

        ses_ended_pub.end(PublishDoneCode::TrackEnded, "session deleted");
        assert!(matches!(
            next(&mut feed).await,
            Feed::SessionEnded { ref session, reason }
                if session == "ses_ended" && reason == "track ended"
        ));

        ses_unauth_pub.end(PublishDoneCode::Unauthorized, "revoked");
        assert!(matches!(
            next(&mut feed).await,
            Feed::SessionEnded { ref session, reason }
                if session == "ses_unauth" && reason == "track unauthorized"
        ));

        // Calling set_sessions with the same set must not re-subscribe stopped sessions.
        feed.set_sessions(desired);
        assert!(
            timeout(Duration::from_millis(120), requests.recv())
                .await
                .is_err(),
            "terminal/rejected sessions must not trigger a resubscribe storm"
        );

        assert!(ses_live_pub.send(track_event_frame(
            "track:session/ses_live/live",
            session_scope("ses_live"),
            SOURCE,
            Some(1),
            vec![session_event_record("evt-live-1", "ses_live", 1)],
        )));
        assert!(matches!(
            next(&mut feed).await,
            Feed::SessionEvent { ref session, .. } if session == "ses_live"
        ));

        assert!(index_pub.send(track_event_frame(
            "track:index",
            machine(),
            SOURCE,
            Some(1),
            vec![index_notice_record("idx-alive", "ses_live")],
        )));
        assert!(matches!(next(&mut feed).await, Feed::IndexEvent(_)));
        assert_eq!(fixture.health.load(Ordering::SeqCst), 1);
    }

    #[compio::test]
    async fn repeated_transient_session_resyncs_back_off_while_index_delivers() {
        let mut fixture = Fixture::bind().await;
        let (client, mut runtime) = fixture.connect().await;
        let requests = runtime.socket().take_track_requests().unwrap();

        let (feed, index_pub) = futures_util::join!(EventFeed::open(&client), async {
            let index_req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(index_req.track(), "index");
            index_req.accept(1)
        });
        let mut feed = feed.unwrap();

        feed.set_sessions(BTreeSet::from(["ses_flaky".into()]));
        let (first_resync, second_pub) = futures_util::join!(next(&mut feed), async {
            let req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(req.track(), "session/ses_flaky/live");
            let first_pub = req.accept(1);
            first_pub.end(PublishDoneCode::InternalError, "transient 1");
            let retry = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(retry.track(), "session/ses_flaky/live");
            retry.accept(1)
        });
        assert!(matches!(
            first_resync,
            Feed::SessionResubscribed(ref id) if id == "ses_flaky"
        ));

        let started = std::time::Instant::now();
        second_pub.end(PublishDoneCode::InternalError, "transient 2");
        assert!(index_pub.send(track_event_frame(
            "track:index",
            machine(),
            SOURCE,
            Some(1),
            vec![index_notice_record("idx-during-backoff", "ses_flaky")],
        )));
        assert!(matches!(next(&mut feed).await, Feed::IndexEvent(_)));

        let (second_resync, elapsed) = futures_util::join!(next(&mut feed), async {
            let retry = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(retry.track(), "session/ses_flaky/live");
            let elapsed = started.elapsed();
            let _third_pub = retry.accept(1);
            elapsed
        });
        assert!(matches!(
            second_resync,
            Feed::SessionResubscribed(ref id) if id == "ses_flaky"
        ));
        assert!(
            elapsed >= INITIAL_RESUBSCRIBE_BACKOFF - Duration::from_millis(15),
            "repeated transient resync must back off instead of tight-looping (elapsed {elapsed:?})"
        );
    }

    #[compio::test]
    async fn session_subscribe_failure_is_isolated_and_completed_pending_is_not_repolled() {
        let mut fixture = Fixture::bind().await;
        let (client, mut runtime) = fixture.connect().await;
        let requests = runtime.socket().take_track_requests().unwrap();

        let (feed, index_pub) = futures_util::join!(EventFeed::open(&client), async {
            let index_req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
            assert_eq!(index_req.track(), "index");
            index_req.accept(1)
        });
        let mut feed = feed.unwrap();

        // Empty session ID fails client.subscribe_session locally with Error::Domain.
        feed.set_sessions(BTreeSet::from([String::new(), "ses_ok".into()]));
        let mut saw_ended = false;
        let mut saw_ok = false;
        let ((), _ok_pub) = futures_util::join!(
            async {
                while !saw_ended || !saw_ok {
                    match next(&mut feed).await {
                        Feed::SessionEnded { session, .. } if session.is_empty() => {
                            saw_ended = true;
                        }
                        Feed::SessionEvent { session, .. } if session == "ses_ok" => {
                            saw_ok = true;
                        }
                        Feed::Lost(reason) => {
                            panic!("per-session subscribe failure must not lose feed: {reason}");
                        }
                        _ => {}
                    }
                }
            },
            async {
                let req = timeout(GUARD, requests.recv()).await.unwrap().unwrap();
                assert_eq!(req.track(), "session/ses_ok/live");
                let ok_pub = req.accept(1);
                assert!(ok_pub.send(track_event_frame(
                    "track:session/ses_ok/live",
                    session_scope("ses_ok"),
                    SOURCE,
                    Some(1),
                    vec![session_event_record("evt-ok", "ses_ok", 1)],
                )));
                ok_pub
            }
        );
        assert!(saw_ended && saw_ok);

        assert!(index_pub.send(track_event_frame(
            "track:index",
            machine(),
            SOURCE,
            Some(1),
            vec![index_notice_record("idx-still-live", "ses_ok")],
        )));
        assert!(matches!(next(&mut feed).await, Feed::IndexEvent(_)));
    }
}
