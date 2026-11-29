use crate::{
    Domain, Error, Events, Scope,
    wire::{self, Request, StreamPlan},
};
use futures_util::{Sink, SinkExt, StreamExt, future::poll_fn};
use prost::Message as _;
use std::{
    collections::{BTreeSet, HashMap},
    future::pending,
    pin::Pin,
    rc::Rc,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch},
    time::{Instant, sleep_until, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        protocol::{CloseFrame, frame::coding::CloseCode},
    },
};
use ycoding_protocol::{
    OPERATIONS,
    connection::{Budgets, Close, Config, Connection, Decision, Direction, Outcome, ProtocolError},
    decode_strict, domain_json, limits, v5,
};

const DELIVERY_TIMEOUT: Duration = Duration::from_millis(limits::DELIVERY_TIMEOUT_MS);

#[derive(Clone)]
pub(crate) struct Owner {
    commands: mpsc::Sender<Command>,
    pub(crate) wake: Arc<Notify>,
    stop: Arc<Stop>,
    retired: watch::Receiver<bool>,
}

#[derive(Default)]
struct Stop {
    requested: Mutex<bool>,
    notify: Notify,
}

impl Stop {
    fn lock(&self) -> MutexGuard<'_, bool> {
        self.requested
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    async fn wait(&self) {
        let notified = self.notify.notified();
        let requested = *self.lock();
        if !requested {
            notified.await;
        }
    }
}

struct WakeOnDrop<'a>(&'a Notify);

impl Drop for WakeOnDrop<'_> {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

impl Owner {
    pub(crate) fn stopping(&self) -> bool {
        *self.stop.lock()
    }

    pub(crate) async fn shutdown(&self) -> Result<(), Error> {
        *self.stop.lock() = true;
        self.stop.notify.notify_waiters();
        let mut retired = self.retired.clone();
        retired
            .wait_for(|retired| *retired)
            .await
            .map_err(|_| Error::Transport("protocol owner stopped without a retirement receipt"))?;
        Ok(())
    }

    pub(crate) async fn submit<T>(
        &self,
        request: Request,
        reply: Reply,
        answer: oneshot::Receiver<Result<T, Error>>,
    ) -> Result<T, Error> {
        if self.stopping() {
            return Err(Error::Unsent);
        }
        let _wake = WakeOnDrop(&self.wake);
        let mut answer = answer;
        let sent = Arc::new(AtomicBool::new(false));
        self.commands
            .send(Command {
                request,
                reply,
                sent: sent.clone(),
            })
            .await
            .map_err(|_| Error::Unsent)?;
        (&mut answer)
            .await
            .unwrap_or_else(|_| Err(send_disposition(&sent)))
    }
}

struct Command {
    request: Request,
    reply: Reply,
    sent: Arc<AtomicBool>,
}

pub(crate) enum Reply {
    Call(oneshot::Sender<Result<Domain, Error>>),
    Stream {
        ready: oneshot::Sender<Result<Option<Domain>, Error>>,
        end: oneshot::Sender<Result<(), Error>>,
        batches: mpsc::Sender<Batch>,
    },
    Cleanup,
}

impl Reply {
    fn reject(self, error: Error) {
        match self {
            Self::Call(reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Stream { ready, .. } => {
                let _ = ready.send(Err(error));
            }
            Self::Cleanup => {}
        }
    }

    fn abandoned(&self, sent: &AtomicBool) -> bool {
        match self {
            Self::Call(reply) => reply.is_closed(),
            Self::Stream { ready, .. } => ready.is_closed() && !sent.load(Ordering::Acquire),
            Self::Cleanup => false,
        }
    }
}

struct Pending {
    sent: Arc<AtomicBool>,
    plan: Option<StreamPlan>,
    reply: Reply,
}

pub(crate) struct Batch {
    pub(crate) events: Events,
    _budget: OwnedSemaphorePermit,
}

struct Delivery {
    end: oneshot::Sender<Result<(), Error>>,
    batches: mpsc::Sender<Batch>,
}

struct Stream {
    plan: StreamPlan,
    scope: v5::Scope,
    delivery: Option<Delivery>,
    synced: bool,
    cleanup_at: Option<u64>,
}

struct Driver {
    connection: Connection,
    source_epoch: Arc<str>,
    connection_epoch: Option<String>,
    ready: Option<oneshot::Sender<Result<(), Error>>>,
    start: Instant,
    pending: HashMap<String, Pending>,
    streams: HashMap<String, Stream>,
    budget: Arc<Semaphore>,
    close: Option<Close>,
}

pub(crate) async fn open<S>(
    socket: WebSocketStream<S>,
    source_epoch: Arc<str>,
) -> Result<Owner, Error>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (ready, established) = oneshot::channel();
    let (commands, receive) = mpsc::channel(limits::PENDING_REQUESTS as usize);
    let wake = Arc::new(Notify::new());
    let stop = Arc::new(Stop::default());
    let (retire, retired) = watch::channel(false);
    let owner = Owner {
        commands,
        wake: wake.clone(),
        stop: stop.clone(),
        retired,
    };
    let runtime =
        tokio::runtime::Handle::try_current().map_err(|_| Error::Transport("no Tokio runtime"))?;
    std::thread::Builder::new()
        .name("ycoding-v5-client".into())
        .spawn(move || {
            runtime.block_on(run(socket, source_epoch, receive, wake, ready, &stop));
            let _ = retire.send_replace(true);
        })
        .map_err(|_| Error::Transport("could not start the protocol owner"))?;
    established
        .await
        .map_err(|_| Error::Transport("protocol owner closed during handshake"))??;
    Ok(owner)
}

async fn run<S: AsyncRead + AsyncWrite + Unpin>(
    mut socket: WebSocketStream<S>,
    source_epoch: Arc<str>,
    mut commands: mpsc::Receiver<Command>,
    wake: Arc<Notify>,
    ready: oneshot::Sender<Result<(), Error>>,
    stop: &Stop,
) {
    let config = Config {
        local_role: v5::PeerRole::LocalClient,
        peer_role: v5::PeerRole::Server,
        source_epoch: String::new(),
        connection_epoch: String::new(),
        budgets: Budgets::default(),
        authorized_sessions: BTreeSet::new(),
        authorized_workspaces: BTreeSet::new(),
        reservation: None,
        event_types: OPERATIONS
            .iter()
            .filter(|operation| {
                operation
                    .roles
                    .contains(&(v5::PeerRole::LocalClient as i32))
            })
            .flat_map(|operation| operation.event_types.iter().cloned())
            .collect(),
    };
    let connection = match Connection::new(config, OPERATIONS.clone(), 0) {
        Ok(connection) => connection,
        Err(error) => {
            let _ = ready.send(Err(Error::Protocol(error)));
            return;
        }
    };
    let mut driver = Driver {
        connection,
        source_epoch,
        connection_epoch: None,
        ready: Some(ready),
        start: Instant::now(),
        pending: HashMap::new(),
        streams: HashMap::new(),
        budget: Arc::new(Semaphore::new(limits::EVENT_QUEUE_BYTES as usize)),
        close: None,
    };
    let result = tokio::select! {
        biased;
        _ = stop.wait() => Ok(()),
        result = driver.drive(&mut socket, &mut commands, &wake, stop) => result,
    };
    commands.close();
    let close = driver.finish(result.err());
    if let Some(close) = close {
        let message = Message::Close(Some(CloseFrame {
            code: CloseCode::from(close.code),
            reason: close.reason().as_ref().into(),
        }));
        tokio::select! {
            biased;
            _ = stop.wait() => {},
            _ = timeout(Duration::from_secs(1), socket.send(message)) => {},
        }
    }
}

impl Driver {
    async fn drive<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        socket: &mut WebSocketStream<S>,
        commands: &mut mpsc::Receiver<Command>,
        wake: &Notify,
        stop: &Stop,
    ) -> Result<(), Error> {
        self.connection.start(0).map_err(Error::Protocol)?;
        loop {
            self.cancel_abandoned()?;
            self.flush(socket, stop).await?;
            if *stop.lock() {
                return Ok(());
            }
            if self.connection_epoch.is_some()
                && let Some(ready) = self.ready.take()
            {
                let _ = ready.send(Ok(()));
            }
            let timer = self
                .connection
                .next_deadline()
                .into_iter()
                .chain(
                    self.streams
                        .values()
                        .filter_map(|stream| stream.cleanup_at)
                        .map(|at| at.saturating_add(limits::DELIVERY_TIMEOUT_MS)),
                )
                .min();
            tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.admit(command),
                    None => return Ok(()),
                },
                message = socket.next() => match message {
                    Some(Ok(Message::Binary(bytes))) => self.receive(&bytes)?,
                    Some(Ok(Message::Ping(_))) => self.flush_socket(socket).await?,
                    Some(Ok(Message::Pong(_))) => {},
                    Some(Ok(Message::Text(_) | Message::Frame(_))) => return Err(Error::Protocol(ProtocolError::Malformed)),
                    _ => return Err(Error::Transport("WebSocket receive")),
                },
                _ = wake.notified() => {},
                _ = async {
                    if let Some(at) = timer { sleep_until(self.start + Duration::from_millis(at)).await; }
                    else { pending::<()>().await; }
                } => {},
            }
        }
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn enqueue(&mut self, request: Request) -> Result<(String, Option<StreamPlan>), ProtocolError> {
        let epoch = self
            .connection_epoch
            .as_deref()
            .ok_or(ProtocolError::Epoch)?;
        let reserved = request.reserve(epoch);
        let now = self.now();
        let id = self.connection.request(
            request.operation.operation_id,
            request.scope,
            request.payload,
            reserved,
            now,
        )?;
        Ok((id, request.stream))
    }

    fn admit(&mut self, command: Command) {
        let Command {
            request,
            reply,
            sent,
        } = command;
        if reply.abandoned(&sent) {
            return;
        }
        match self.enqueue(request) {
            Ok((id, plan)) => {
                self.pending.insert(id, Pending { sent, plan, reply });
            }
            Err(error) => reply.reject(Error::RequestRejected(error)),
        }
    }

    fn cancel_abandoned(&mut self) -> Result<(), Error> {
        let abandoned = self
            .pending
            .iter()
            .filter(|(_, work)| work.reply.abandoned(&work.sent))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in abandoned {
            let now = self.now();
            let decisions = self
                .connection
                .cancel_request(&id, now)
                .map_err(Error::Protocol)?;
            self.apply(decisions, 0)?;
        }
        let now = self.now();
        let cleanup = self
            .streams
            .iter_mut()
            .filter_map(|(id, stream)| {
                if stream
                    .delivery
                    .as_ref()
                    .is_some_and(|delivery| delivery.batches.is_closed())
                {
                    stream.delivery = None;
                }
                if stream.delivery.is_none() && stream.cleanup_at.is_none() {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        if self
            .streams
            .values()
            .filter_map(|stream| stream.cleanup_at)
            .any(|at| now.saturating_sub(at) >= limits::DELIVERY_TIMEOUT_MS)
        {
            return Err(Error::Protocol(ProtocolError::Limit));
        }
        for id in cleanup {
            let request = Request::new(
                "event.unsubscribe",
                Scope::Global,
                wire::object([("subscription_id", wire::text(&id))]),
                false,
            )?;
            match self.enqueue(request) {
                Ok((request_id, _)) => {
                    self.pending.insert(
                        request_id,
                        Pending {
                            sent: Arc::new(AtomicBool::new(false)),
                            plan: None,
                            reply: Reply::Cleanup,
                        },
                    );
                    if let Some(stream) = self.streams.get_mut(&id) {
                        stream.cleanup_at = Some(now);
                    }
                }
                Err(ProtocolError::Limit) => break,
                Err(error) => return Err(Error::Protocol(error)),
            }
        }
        Ok(())
    }

    async fn flush<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        socket: &mut WebSocketStream<S>,
        stop: &Stop,
    ) -> Result<(), Error> {
        loop {
            let now = self.now();
            let prepared = self.connection.prepare_handoff(now);
            let notifications = self.connection.take_decisions();
            self.apply(notifications, 0)?;
            let Some(prepared) = prepared else {
                return Ok(());
            };
            timeout(
                DELIVERY_TIMEOUT,
                poll_fn(|cx| Pin::new(&mut *socket).poll_ready(cx)),
            )
            .await
            .map_err(|_| Error::Transport("WebSocket send timed out"))?
            .map_err(|_| Error::Transport("WebSocket send"))?;
            if let Some(v5::frame::Body::Request(request)) = &prepared.frame().body
                && self
                    .pending
                    .get(&request.request_id)
                    .is_some_and(|work| work.reply.abandoned(&work.sent))
            {
                self.connection
                    .abort_prepared(prepared)
                    .map_err(Error::Protocol)?;
                self.cancel_abandoned()?;
                continue;
            }
            let bytes = prepared.frame().encode_to_vec();
            let now = self.now();
            let sent = {
                let stopped = stop.lock();
                if *stopped {
                    return Ok(());
                }
                let decisions = self
                    .connection
                    .handoff(prepared, bytes.len() as u64, now)
                    .map_err(Error::Protocol)?;
                let mut sent = false;
                for decision in decisions {
                    if let Decision::Send(frame) = decision {
                        if let Some(v5::frame::Body::Request(request)) = &frame.body
                            && let Some(work) = self.pending.get(&request.request_id)
                        {
                            work.sent.store(true, Ordering::Release);
                        }
                        Pin::new(&mut *socket)
                            .start_send(Message::Binary(bytes.into()))
                            .map_err(|_| Error::Transport("WebSocket send"))?;
                        sent = true;
                        break;
                    }
                    self.apply(vec![decision], 0)?;
                }
                sent
            };
            if sent {
                self.flush_socket(socket).await?;
            }
        }
    }

    async fn flush_socket<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        socket: &mut WebSocketStream<S>,
    ) -> Result<(), Error> {
        timeout(DELIVERY_TIMEOUT, socket.flush())
            .await
            .map_err(|_| Error::Transport("WebSocket send timed out"))?
            .map_err(|_| Error::Transport("WebSocket send"))
    }

    fn receive(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let Some(token) = self.connection.admit_incoming(bytes.len() as u64) else {
            return Err(Error::Protocol(ProtocolError::Limit));
        };
        let Ok(frame) = decode_strict::<v5::Frame>(bytes) else {
            let decisions = self
                .connection
                .reject_incoming(&token)
                .map_err(Error::Protocol)?;
            return self.apply(decisions, 0);
        };
        let ready_epoch = if let Some(v5::frame::Body::Ready(ready)) = &frame.body {
            if ready.source_epoch != self.source_epoch.as_ref() {
                return Err(Error::IdentityMismatch);
            }
            Some(ready.connection_epoch.clone())
        } else {
            None
        };
        let ordinal = frame.delivery_ordinal;
        let normal = frame.ledger == Some(v5::LedgerClass::Normal as i32)
            && matches!(
                &frame.body,
                Some(v5::frame::Body::Result(_) | v5::frame::Body::Control(_)),
            );
        let now = self.now();
        let decisions = self
            .connection
            .accept_incoming(&token, frame, now)
            .map_err(Error::Protocol)?;
        let receipt = if normal
            && !decisions.iter().any(|decision| {
                matches!(
                    decision,
                    Decision::Resync(_) | Decision::AssetMetadata { .. }
                )
            }) {
            Some(v5::LedgerClass::Normal)
        } else if decisions
            .iter()
            .any(|decision| matches!(decision, Decision::Events(_)))
        {
            Some(v5::LedgerClass::Event)
        } else {
            None
        };
        if decisions
            .iter()
            .any(|decision| matches!(decision, Decision::Established))
        {
            self.connection_epoch = Some(ready_epoch.ok_or(Error::Protocol(ProtocolError::Epoch))?);
        }
        self.apply(decisions, bytes.len())?;
        if let Some(class) = receipt {
            let now = self.now();
            self.connection
                .consume(
                    class,
                    ordinal.ok_or(Error::Protocol(ProtocolError::Malformed))?,
                    now,
                )
                .map_err(Error::Protocol)?;
        }
        Ok(())
    }

    fn apply(&mut self, decisions: Vec<Decision>, frame_bytes: usize) -> Result<(), Error> {
        for decision in decisions {
            match decision {
                Decision::Established | Decision::Control(_) | Decision::AssetMetadata { .. } => {}
                Decision::Settled {
                    request_id,
                    outcome,
                } => self.settle(&request_id, outcome)?,
                Decision::Events(batch) => self.events(batch, frame_bytes)?,
                Decision::Resync(resync) => {
                    let ids = self
                        .streams
                        .iter()
                        .filter(|(_, stream)| stream.scope == resync.scope)
                        .map(|(id, _)| id.clone())
                        .collect::<Vec<_>>();
                    let reason = if resync.source_epoch == self.source_epoch.as_ref() {
                        "runtime reported a delivery gap"
                    } else {
                        "event source changed"
                    };
                    for id in ids {
                        self.invalidate(&id, Error::ResyncRequired(reason))?;
                    }
                }
                Decision::StreamComplete(id) => {
                    if let Some(stream) = self.streams.remove(&id)
                        && let Some(delivery) = stream.delivery
                    {
                        let result = if stream.plan.is_finite() && stream.synced {
                            Ok(())
                        } else {
                            Err(Error::ResyncRequired(
                                "stream ended without a complete replay",
                            ))
                        };
                        let _ = delivery.end.send(result);
                    }
                }
                Decision::Closed(close) => {
                    let error = close.category;
                    self.close = Some(close);
                    return Err(Error::Protocol(error));
                }
                _ => return Err(Error::Protocol(ProtocolError::Direction)),
            }
        }
        Ok(())
    }

    fn settle(&mut self, id: &str, outcome: Outcome) -> Result<(), Error> {
        let Some(Pending { plan, reply, .. }) = self.pending.remove(id) else {
            return Ok(());
        };
        let result = match outcome {
            Outcome::Unsent => Err(Error::Unsent),
            Outcome::Unknown => Err(Error::Unknown),
            Outcome::Rejected(payload) => match wire::decode(&payload) {
                Ok(domain) => Err(Error::Server {
                    type_name: payload.type_name,
                    payload: domain,
                }),
                Err(error) => Err(error),
            },
            Outcome::Success { payload, .. } => wire::decode(&payload),
            Outcome::BulkSuccess { start, bytes, .. } => {
                self.connection
                    .release_bulk(&start.transfer_id)
                    .map_err(Error::Protocol)?;
                domain_json::decode(&start.type_name, &bytes)
                    .map_err(|error| Error::Domain(error.0))
            }
            Outcome::AssetSuccess {
                start,
                metadata,
                bytes,
                ..
            } => {
                self.connection
                    .release_bulk(&start.transfer_id)
                    .map_err(Error::Protocol)?;
                wire::decode(&metadata.metadata).map(|metadata| {
                    wire::object([
                        ("metadata", metadata),
                        ("bytes", Domain::Bytes(Rc::unwrap_or_clone(bytes))),
                    ])
                })
            }
        };
        match (reply, result) {
            (Reply::Call(reply), result) => {
                let _ = reply.send(result);
            }
            (
                Reply::Stream {
                    ready,
                    end,
                    batches,
                },
                Ok(answer),
            ) => {
                let plan = plan.ok_or(Error::Protocol(ProtocolError::Malformed))?;
                let sub_id = match wire::subscription_id(&answer) {
                    Ok(value) => value,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return Err(Error::Protocol(ProtocolError::Malformed));
                    }
                };
                let scope = plan.scope();
                let now = self.now();
                if let Err(error) = self.connection.accept_subscription(
                    id,
                    sub_id.clone(),
                    scope.clone(),
                    now,
                    Direction::Receive,
                    None,
                ) {
                    let _ = ready.send(Err(Error::Protocol(error)));
                    return Err(Error::Protocol(error));
                }
                let connected = if matches!(&plan, StreamPlan::Public(_)) {
                    let epoch = self
                        .connection_epoch
                        .as_deref()
                        .ok_or(Error::Protocol(ProtocolError::Epoch))?;
                    Some(wire::object([
                        ("id", wire::text(epoch)),
                        ("sourceEpoch", wire::text(&self.source_epoch)),
                        ("type", wire::text("server.connected")),
                        ("data", wire::object([])),
                    ]))
                } else {
                    None
                };
                let delivery = ready
                    .send(Ok(connected))
                    .ok()
                    .map(|_| Delivery { end, batches });
                self.streams.insert(
                    sub_id,
                    Stream {
                        plan,
                        scope,
                        delivery,
                        synced: false,
                        cleanup_at: None,
                    },
                );
            }
            (reply, Err(error)) => reply.reject(error),
            (Reply::Cleanup, Ok(_)) => {}
        }
        Ok(())
    }

    fn events(&mut self, batch: v5::EventBatch, frame_bytes: usize) -> Result<(), Error> {
        let id = batch.subscription_id.clone();
        let Some(stream) = self.streams.get_mut(&id) else {
            return Err(Error::Protocol(ProtocolError::Unknown));
        };
        let Some(delivery) = &stream.delivery else {
            return Ok(());
        };
        let Ok(budget) = self
            .budget
            .clone()
            .try_acquire_many_owned(frame_bytes as u32)
        else {
            return self.invalidate(&id, Error::ResyncRequired("event buffer is full"));
        };
        let events = match stream
            .plan
            .events(batch, &self.source_epoch, &mut stream.synced)
        {
            Ok(events) => events,
            Err(error) => return self.invalidate(&id, error),
        };
        if events.is_empty() {
            return Ok(());
        }
        match delivery.batches.try_send(Batch {
            events,
            _budget: budget,
        }) {
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.invalidate(&id, Error::ResyncRequired("event buffer is full"))
            }
        }
    }

    fn invalidate(&mut self, id: &str, error: Error) -> Result<(), Error> {
        if let Some(stream) = self.streams.get_mut(id)
            && let Some(delivery) = stream.delivery.take()
        {
            let _ = delivery.end.send(Err(error));
        }
        let now = self.now();
        self.connection
            .begin_hydration(id)
            .map_err(Error::Protocol)?;
        self.connection
            .complete_hydration(id, self.source_epoch.to_string(), now)
            .map_err(Error::Protocol)?;
        Ok(())
    }

    fn finish(&mut self, error: Option<Error>) -> Option<Close> {
        let notifications = self.connection.take_decisions();
        let _ = self.apply(notifications, 0);
        let decisions = match error.as_ref() {
            Some(Error::Protocol(category)) => self.connection.close(*category),
            Some(Error::IdentityMismatch) => self.connection.close(ProtocolError::Epoch),
            _ => self.connection.disconnect(false),
        };
        let _ = self.apply(decisions, 0);
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(Err(
                error.unwrap_or(Error::Transport("WebSocket closed before Ready"))
            ));
        }
        for (_, work) in self.pending.drain() {
            work.reply.reject(send_disposition(&work.sent));
        }
        for (_, stream) in self.streams.drain() {
            if let Some(delivery) = stream.delivery {
                let _ = delivery.end.send(Err(Error::StreamInterrupted));
            }
        }
        self.close.take()
    }
}

fn send_disposition(sent: &AtomicBool) -> Error {
    if sent.load(Ordering::Acquire) {
        Error::Unknown
    } else {
        Error::Unsent
    }
}
