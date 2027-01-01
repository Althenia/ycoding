pub(crate) mod event_streams;

use crate::{
    convert,
    dispatch::{
        Bulk, CompletionSenders, Failure, ReadFailure, Settled, SlotPermit, WriteSlots,
        availability_read_deadline, completion_channels, normal_response_headroom,
        operation_priority, run_mutation, run_read, spawn_read_stream,
    },
    log,
    server::Shared,
    wire_trace::Trace,
};
use futures_util::FutureExt as _;
use maitake_sync::{Semaphore, WaitQueue};
use prost::{Message, Name};
use see::sync as watch;
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
    time::{Duration, Instant},
};
use ycoding_core::event_feed::Subscriber;
use ycoding_core::exec::{TaskError, TaskHandle};
use ycoding_core::ycoding_schema::{DomainDecode, JsonValue, LosslessString, session};
use ycoding_core::ycoding_store::analytics::operations::{self, Metric, Outcome};
use ycoding_moq::{
    Carrier, Incoming, Mapping, PublishDoneCode, REQUEST_ERROR_DOES_NOT_EXIST,
    REQUEST_ERROR_INTERNAL_ERROR, TrackPublisher, TrackRequest,
};
use ycoding_protocol::{
    connection::{Close, Config, Connection, Decision, EventMetadata, ProtocolError},
    decode_strict, limits, v5,
};

const LOG_PAGE: usize = 64;

struct Inflight {
    cancelled: Arc<AtomicBool>,
    profile_abort: Option<futures_util::future::AbortHandle>,
    abort: Option<TaskHandle<()>>,
    trace: Option<Trace>,
    mutation: bool,
}

struct Transfer {
    bulk: Bulk,
    transfer_id: String,
    started: bool,
    offset: usize,
    index: u32,
}

enum Progress {
    Blocked,
    Done,
    Live,
    Failed(ProtocolError),
}

struct PendingLog {
    session: session::Id,
    after: Option<i64>,
    follow: bool,
    scope: v5::Scope,
}

struct LiveSub {
    request_id: String,
    sub_id: String,
    session: session::Id,
    scope: v5::Scope,
    initial_after: Option<i64>,
    next: Option<i64>,
    follow: bool,
    accepted: bool,
    result_handed: bool,
    dirty: bool,
    synced: bool,
    last_created_ms: i64,
    page: LogPage,
}

type LogRead = Result<ycoding_core::session::log::Page, ycoding_core::ycoding_store::Error>;

#[derive(Default)]
enum LogPage {
    #[default]
    Idle,
    Loading(TaskHandle<LogRead>),
    Ready(LogRead, usize),
    Ending,
}

fn durable_aggregate(scope: &v5::Scope, sub_id: &str) -> String {
    match &scope.target {
        Some(v5::scope::Target::Session(session)) => session.clone(),
        _ => sub_id.into(),
    }
}

type WriteQueue = VecDeque<(futures_util::future::BoxFuture<'static, ()>, Unsettled)>;

#[derive(Clone, PartialEq, Eq, Hash)]
struct WriteLane {
    session: Option<String>,
    decision: bool,
}

#[derive(Default)]
struct Lanes(Arc<std::sync::Mutex<HashMap<WriteLane, WriteQueue>>>);

impl Lanes {
    fn submit<F>(&mut self, key: Option<String>, job: F, unsettled: Unsettled)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let key = WriteLane {
            decision: key.is_some()
                && crate::dispatch::session_decision(&unsettled.descriptor.diagnostic_name),
            session: key,
        };
        let mut lanes = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(queue) = lanes.get_mut(&key) {
            queue.push_back((job.boxed(), unsettled));
            return;
        }
        lanes.insert(key.clone(), VecDeque::new());
        drop(lanes);
        let lanes = self.0.clone();
        ycoding_core::exec::spawn_local(async move {
            let mut current = (job.boxed(), unsettled);
            loop {
                let (job, unsettled) = current;
                if !unsettled.cancelled.load(Ordering::Acquire) {
                    run_write(key.session.as_deref(), job, unsettled).await;
                }
                let mut lanes = lanes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(next) = lanes.get_mut(&key).and_then(VecDeque::pop_front) else {
                    lanes.remove(&key);
                    break;
                };
                current = next;
            }
        })
        .detach();
    }

    fn discard_cancelled(&self) {
        for queue in self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values_mut()
        {
            queue.retain(|(_, pending)| !pending.cancelled.load(Ordering::Acquire));
        }
    }
}

/// Settles a request whose handler never completed on the pool (worker exit, overload or
/// panic) so the connection never waits on it forever.
struct Unsettled {
    completions: async_channel::Sender<(String, Option<Settled>)>,
    cancelled: Arc<AtomicBool>,
    request_id: String,
    descriptor: v5::OperationDescriptor,
}

impl Unsettled {
    async fn settle(self, error: ReadFailure) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let settled = self.failure(error);
        let _ = self
            .completions
            .send((self.request_id, Some(settled)))
            .await;
    }

    fn failure(&self, error: ReadFailure) -> Settled {
        let message = match error {
            ReadFailure::Worker(TaskError::Cancelled) => {
                "Request worker stopped before the request completed"
            }
            ReadFailure::Worker(TaskError::Overloaded) => crate::wire_trace::LOCAL_OVERLOAD,
            ReadFailure::Worker(TaskError::Panicked) => "Request handler failed",
            ReadFailure::Deadline => crate::wire_trace::READ_TIMEOUT,
        };
        Settled::Result(v5::Result {
            request_id: self.request_id.clone(),
            operation_id: self.descriptor.operation_id,
            settlement: self.descriptor.settlement,
            outcome: Some(v5::result::Outcome::Error(
                Failure::Unavailable(message.into()).payload(&self.descriptor),
            )),
        })
    }
}

// Request handlers run on the CorePool, pinned by Session, so the runtime thread that accepts
// connections, drives QUIC and WebSocket I/O and answers /api/health never runs handler work.
// The local shim owns the remote handle: aborting or dropping it cancels the handler.
fn offload<F>(key: Option<&str>, job: F, unsettled: Unsettled) -> TaskHandle<()>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let key = key.map(str::to_owned);
    ycoding_core::exec::spawn_local(async move { run_write(key.as_deref(), job, unsettled).await })
}

async fn run_write<F>(key: Option<&str>, job: F, unsettled: Unsettled)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let outcome = run_mutation(key, &unsettled.descriptor.diagnostic_name, job).await;
    if let Err(error) = outcome {
        unsettled.settle(ReadFailure::Worker(error)).await;
    }
}

fn offload_read<F>(session: Option<&str>, job: F, unsettled: Unsettled) -> TaskHandle<()>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let pool = ycoding_core::exec::CorePool::global();
    let exclude = session
        .zip(pool.as_ref())
        .map(|(id, pool)| pool.core_for_session(id));
    let deadline = availability_read_deadline(&unsettled.descriptor.diagnostic_name);
    ycoding_core::exec::spawn_local(async move {
        if let Err(error) =
            run_read(pool, exclude, crate::liveness::STALL_BOUND, deadline, job).await
        {
            unsettled.settle(error).await;
        }
    })
}

struct Driver {
    connection: Connection,
    shared: Arc<Shared>,
    epoch: String,
    tracks: bool,
    peer_contract: Option<String>,
    closed: Arc<AtomicBool>,
    started: Instant,
    inflight: HashMap<String, Inflight>,
    read_slots: Arc<Semaphore>,
    write_slots: WriteSlots,
    lanes: Lanes,
    completions: CompletionSenders<(String, Option<Settled>)>,
    close: Option<Close>,
    pending_completions: VecDeque<(String, Settled, bool)>,
    response_turns: ycoding_protocol::connection::RequestTurns,
    transfers: VecDeque<Transfer>,
    active_transfers: HashMap<String, (String, usize)>,
    next_transfer: u64,
    pending_logs: HashMap<String, PendingLog>,
    subs: Vec<LiveSub>,
    pending_events: HashMap<String, v5::Scope>,
    streams: Vec<event_streams::Stream>,
    follow: Option<Subscriber>,
    wake: Arc<WaitQueue>,
    track_stop: watch::Sender<bool>,
    dynamic_tracks: crate::tracks::DynamicTracks,
    bound_tracks: HashMap<String, TrackPublisher>,
}

pub(crate) async fn run(
    mut carrier: Carrier,
    shared: Arc<Shared>,
    shutdown: watch::Receiver<bool>,
) {
    let epoch = shared.next_epoch();
    let stop = crate::health::ConnectionStop::new(
        &shared.environment.services.identity.source_epoch,
        &epoch,
    );
    let tracks = carrier.mapping() == Mapping::Tracks;
    let mut track_requests = if tracks {
        carrier.take_track_requests()
    } else {
        None
    };
    let config = Config {
        local_role: v5::PeerRole::Server,
        peer_role: v5::PeerRole::LocalClient,
        source_epoch: shared.environment.services.identity.source_epoch.clone(),
        connection_epoch: epoch.clone(),
        budgets: ycoding_protocol::connection::Budgets {
            ping_interval_ms: shared
                .environment
                .services
                .budgets
                .ping_interval_ms
                .min(1_000),
            ..shared.environment.services.budgets.clone()
        },
        authorized_sessions: BTreeSet::new(),
        authorized_workspaces: BTreeSet::new(),
        reservation: None,
        event_types: BTreeSet::from([
            "ycoding.v5.SessionLogItem".into(),
            "ycoding.v5.PublicEvent".into(),
            v5::IndexNotice::full_name(),
        ]),
        tracks,
    };
    let Ok(mut connection) = Connection::new(config, shared.dispatcher.descriptors(), 0) else {
        return;
    };
    connection.set_pong_timeout_ms(ycoding_protocol::connection::PONG_TIMEOUT_MS);
    let (completions, mut results) = completion_channels(limits::PENDING_REQUESTS as usize * 2);
    let (track_stop, _) = watch::channel(false);
    let wake = Arc::new(WaitQueue::new());
    let dynamic_tracks = crate::tracks::DynamicTracks::new(wake.clone());
    dynamic_tracks.bind(&mut connection);
    let mut driver = Driver {
        connection,
        shared,
        epoch,
        tracks,
        peer_contract: None,
        closed: Arc::new(AtomicBool::new(false)),
        started: Instant::now(),
        inflight: HashMap::new(),
        read_slots: Arc::new(Semaphore::new(limits::PENDING_REQUESTS as usize)),
        write_slots: WriteSlots::new(),
        lanes: Lanes::default(),
        completions,
        close: None,
        pending_completions: VecDeque::new(),
        response_turns: ycoding_protocol::connection::RequestTurns::default(),
        transfers: VecDeque::new(),
        active_transfers: HashMap::new(),
        next_transfer: 1,
        pending_logs: HashMap::new(),
        subs: Vec::new(),
        pending_events: HashMap::new(),
        streams: Vec::new(),
        follow: None,
        wake: wake.clone(),
        track_stop,
        dynamic_tracks,
        bound_tracks: HashMap::new(),
    };
    enum Event {
        Incoming(Incoming),
        Completed(Result<(String, Option<Settled>), async_channel::RecvError>),
        Track(Result<TrackRequest, async_channel::RecvError>),
        StreamRead,
        Wake,
        Timer,
        Shutdown,
    }
    'drive: loop {
        let queued = driver
            .connection
            .pong_overdue(driver.now())
            .then(|| carrier.try_recv())
            .flatten();
        let event = 'event: {
            if let Some(incoming) = queued {
                break 'event Event::Incoming(incoming);
            }
            let capacity = carrier.send_capacity().min(32);
            let (frames, has_more) = driver.pump_up_to(capacity, 32);
            for frame in frames {
                let stopped = if stop.pending() {
                    v5::Frame::decode(frame.as_slice())
                        .ok()
                        .and_then(|frame| match frame.body {
                            Some(v5::frame::Body::Result(result))
                                if result.operation_id == 3017 =>
                            {
                                Some(result.request_id)
                            }
                            _ => None,
                        })
                } else {
                    None
                };
                if !carrier.send(frame) {
                    driver.transport(Outcome::Failed);
                    return;
                }
                if let Some(request) = stopped {
                    stop.sent(&request);
                }
            }
            if let Some(close) = driver.close.take() {
                if close.code != 1012 {
                    driver.transport(Outcome::Failed);
                }
                tracing::info!(
                    connection = %driver.epoch,
                    initiator = "local",
                    code = close.code,
                    reason = %close.reason(),
                    cause = driver.connection.close_cause().unwrap_or("none"),
                    uptime_ms = driver.started.elapsed().as_millis() as u64,
                    streams = driver.subs.len() + driver.streams.len(),
                    silent_ms = ?driver.connection.silent_ms(driver.now()),
                    waiting_frames = crate::wire_trace::waiting_frames(&mut carrier),
                    queued_bytes = driver.connection.ping_timeout_backlog().map(|at| at.queued_bytes), unacknowledged_bytes = driver.connection.ping_timeout_backlog().map(|at| at.unacknowledged_bytes),
                    "closing v5 connection"
                );
                carrier.close(close.code, close.reason().as_ref()).await;
                break 'drive;
            }
            let deadline = driver
                .connection
                .next_deadline()
                .and_then(|ms| driver.started.checked_add(Duration::from_millis(ms)));
            let wait_event = async {
                let mut resumed = std::pin::pin!(carrier.send_resumed().fuse());
                let mut incoming = std::pin::pin!(carrier.recv().fuse());
                let pending = driver.pending_completions.len();
                let pending_writes = driver
                    .pending_completions
                    .iter()
                    .filter(|(_, _, mutation)| *mutation)
                    .count();
                let mut completed = std::pin::pin!(
                    results
                        .recv_available(
                            pending - pending_writes < limits::PENDING_REQUESTS as usize,
                            pending_writes < limits::PENDING_REQUESTS as usize,
                        )
                        .fuse()
                );
                let established = driver.connection.is_established();
                let mut track = std::pin::pin!(
                    async {
                        match track_requests.as_ref().filter(|_| established) {
                            Some(receiver) => receiver.recv().await,
                            None => std::future::pending().await,
                        }
                    }
                    .fuse()
                );
                let mut woke = std::pin::pin!(wake.wait().fuse());
                let mut timer = std::pin::pin!(
                    async {
                        match deadline {
                            Some(due) => ycoding_core::exec::sleep_until(due).await,
                            None => std::future::pending().await,
                        }
                    }
                    .fuse()
                );
                let mut halted = std::pin::pin!(shutdown.changed().fuse());
                let mut page = std::pin::pin!(driver.stream_read_ready().fuse());
                futures_util::select! {
                    incoming = incoming => Event::Incoming(incoming),
                    completed = completed => Event::Completed(completed),
                    request = track => Event::Track(request),
                    _ = page => Event::StreamRead,
                    _ = woke => Event::Wake,
                    _ = resumed => Event::Wake,
                    _ = timer => Event::Timer,
                    _ = halted => Event::Shutdown,
                }
            };
            if has_more {
                match futures_util::future::select(
                    std::pin::pin!(wait_event),
                    std::pin::pin!(ycoding_core::exec::yield_now()),
                )
                .await
                {
                    futures_util::future::Either::Left((event, _)) => event,
                    futures_util::future::Either::Right(_) => continue 'drive,
                }
            } else {
                wait_event.await
            }
        };
        match event {
            Event::Incoming(incoming) => {
                let mut next = Some(incoming);
                let mut processed = 0usize;
                let mut closed = false;
                while let Some(incoming) = next {
                    match incoming {
                        Incoming::Frame(bytes) => {
                            driver.receive(&bytes);
                            processed += 1;
                            if driver.close.is_some() || processed >= 16 {
                                break;
                            }
                            next = carrier.try_recv();
                        }
                        Incoming::Oversized(length) => {
                            driver.reject(length);
                            break;
                        }
                        Incoming::Failed => {
                            tracing::info!(connection = %driver.epoch, cause = "carrier_failed", "v5 carrier failed");
                            driver.fail(ProtocolError::Malformed);
                            break;
                        }
                        Incoming::Closed { code, reason } => {
                            driver.transport(if matches!(code, Some(1000 | 1001 | 1012)) {
                                Outcome::Ok
                            } else {
                                Outcome::Failed
                            });
                            tracing::info!(
                                connection = %driver.epoch,
                                initiator = "peer",
                                ?code,
                                reason = crate::wire_trace::close_label(&reason),
                                uptime_ms = driver.started.elapsed().as_millis() as u64,
                                streams = driver.subs.len() + driver.streams.len(),
                                "v5 peer closed the connection"
                            );
                            closed = true;
                            break;
                        }
                    }
                }
                if closed {
                    break;
                }
            }
            Event::Completed(Ok((request_id, result))) => driver.complete(request_id, result),
            Event::Completed(Err(_)) => {}
            Event::Track(Ok(request)) if request.track().starts_with("voice/") => {
                crate::voice_media::dispatch(
                    &carrier,
                    request,
                    driver.shared.environment.services.core.as_ref(),
                    None,
                    driver.track_stop.subscribe(),
                );
            }
            Event::Track(Ok(request)) => driver.handle_track_request(request),
            Event::Track(Err(_)) => track_requests = None,
            Event::Wake | Event::Timer | Event::StreamRead => {}
            Event::Shutdown => driver.fail_with(Close {
                code: 1012,
                category: ProtocolError::Closed,
            }),
        }
    }
}

impl Driver {
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    #[cfg(test)]
    fn pump(&mut self) -> Vec<Vec<u8>> {
        self.pump_up_to(usize::MAX, usize::MAX).0
    }

    fn pump_up_to(&mut self, capacity: usize, max_frames: usize) -> (Vec<Vec<u8>>, bool) {
        let mut frames = Vec::new();
        if capacity == 0 {
            let decisions = self.connection.advance(self.now());
            self.apply(decisions, None);
        }
        let mut pumped = 0usize;
        let mut has_more = false;
        while self.close.is_none() && pumped < max_frames {
            self.feed_completions();
            self.feed_transfers();
            self.feed_subs();
            self.feed_streams();
            let now = self.now();
            let Some(prepared) = self.connection.prepare_handoff(now) else {
                break;
            };
            let is_bound = prepared
                .track_id()
                .is_some_and(|tid| self.bound_tracks.contains_key(tid));
            if !is_bound && frames.len() >= capacity {
                if let Err(error) = self.connection.abort_prepared(prepared) {
                    self.fail(error);
                }
                break;
            }
            let track_id = prepared.track_id().map(str::to_owned);
            let end_track = matches!(
                prepared.frame().body,
                Some(v5::frame::Body::BulkEnd(_) | v5::frame::Body::StreamEnd(_))
            );
            let ended_transfer = match &prepared.frame().body {
                Some(v5::frame::Body::BulkEnd(end)) => Some(end.transfer_id.clone()),
                _ => None,
            };
            let bytes = prepared.frame().encode_to_vec();
            match self.connection.handoff(prepared, bytes.len() as u64, now) {
                Ok(decisions) => {
                    let sent = decisions
                        .iter()
                        .any(|decision| matches!(decision, Decision::Send(_)));
                    self.note_handed(&decisions);
                    self.apply(decisions, None);
                    if sent {
                        if let Some(transfer_id) = ended_transfer {
                            self.active_transfers.remove(&transfer_id);
                        }
                        if let Some(tid) = track_id.as_deref()
                            && self.bound_tracks.contains_key(tid)
                        {
                            let delivered = self
                                .bound_tracks
                                .get(tid)
                                .is_some_and(|publisher| publisher.send(bytes));
                            if !delivered {
                                self.stall_track(tid);
                            } else if end_track
                                && let Some(publisher) = self.bound_tracks.remove(tid)
                            {
                                publisher.end(PublishDoneCode::TrackEnded, "complete");
                            }
                        } else {
                            frames.push(bytes);
                        }
                        pumped += 1;
                    } else {
                        break;
                    }
                }
                Err(error) => self.fail(error),
            }
        }
        if pumped >= max_frames {
            has_more = true;
        }
        let notifications = self.connection.take_decisions();
        self.apply(notifications, None);
        (frames, has_more)
    }

    fn receive(&mut self, bytes: &[u8]) {
        let now = self.now();
        let Some(token) = self.connection.admit_incoming(bytes.len() as u64) else {
            return self.refused();
        };
        let Ok(frame) = decode_strict::<v5::Frame>(bytes) else {
            return match self.connection.reject_incoming(&token) {
                Ok(decisions) => self.apply(decisions, None),
                Err(error) => self.fail(error),
            };
        };
        if let Some(v5::frame::Body::Hello(hello)) = &frame.body {
            self.peer_contract = Some(crate::wire_trace::contract(&hello.contract_digest));
            self.dynamic_tracks.older_peer = self
                .shared
                .dispatcher
                .greeted(&self.epoch, &hello.contract_digest);
        }
        let ordinal = frame.delivery_ordinal;
        let credit = crate::tracks::dynamic_credit(&frame);
        match self.connection.accept_incoming(&token, frame, now) {
            Ok(decisions) => {
                if !self.connection.is_closed()
                    && let Some(credit) = credit
                    && !self
                        .connection
                        .has_event_sender(credit.track_id.as_deref().unwrap_or_default())
                {
                    self.dynamic_tracks.credit(&credit);
                }
                self.apply(decisions, ordinal)
            }
            Err(error) => self.fail(error),
        }
    }

    fn transport(&self, outcome: Outcome) {
        operations::record_keyed(
            Metric::MoqTransport,
            1,
            outcome,
            crate::wire_trace::connection_key(&self.epoch),
        );
    }

    fn reject(&mut self, length: u64) {
        self.transport(Outcome::Busy);
        let Some(token) = self.connection.admit_incoming(length) else {
            return self.refused();
        };
        match self.connection.reject_incoming(&token) {
            Ok(decisions) => self.apply(decisions, None),
            Err(error) => self.fail(error),
        }
    }

    fn refused(&mut self) {
        let decisions = self.connection.take_decisions();
        self.apply(decisions, None);
        if self.close.is_none() {
            self.fail(ProtocolError::Limit);
        }
    }

    fn apply(&mut self, decisions: Vec<Decision>, ordinal: Option<u64>) {
        for decision in decisions {
            match decision {
                Decision::Established => tracing::info!(
                    connection = %self.epoch,
                    mapping = if self.tracks { "tracks" } else { "legacy" },
                    revision = limits::REVISION,
                    version = %self.shared.environment.services.identity.version,
                    local_contract = crate::wire_trace::local_contract(),
                    peer_contract = self.peer_contract.as_deref(),
                    elapsed_ms = self.now(),
                    "v5 connection established"
                ),
                Decision::Send(_) | Decision::EventBatchReleased { .. } => {}
                Decision::TrackStalled { track_id } => self.stall_track(&track_id),
                Decision::Request(request) => {
                    self.consume(ordinal);
                    self.dispatch(request);
                }
                Decision::Control(_) => self.consume(ordinal),
                Decision::CancelWork { target, mutation } => {
                    let started = Instant::now();
                    self.cancel(&target, mutation);
                    operations::record_workload(
                        Metric::CancelLatencyMicros,
                        started.elapsed().as_micros() as u64,
                        Outcome::Ok,
                        1,
                        0,
                    );
                }
                Decision::Closed(close) => self.fail_with(close),
                _ => self.fail(ProtocolError::Direction),
            }
        }
    }

    fn stall_track(&mut self, track_id: &str) {
        operations::record_keyed(
            Metric::MoqTrackBackpressure,
            1,
            Outcome::Timeout,
            crate::wire_trace::connection_key(&self.epoch),
        );
        self.transport(Outcome::Timeout);
        if let Some(publisher) = self.bound_tracks.remove(track_id) {
            publisher.end(PublishDoneCode::TooFarBehind, "track stalled");
        }
        if let Some(transfer_id) = track_id.strip_prefix("bulk/") {
            self.transfers
                .retain(|transfer| transfer.transfer_id != transfer_id);
            self.active_transfers.remove(transfer_id);
        }
        let epoch = self.epoch.clone();
        let subscriptions = &self.shared.environment.subscriptions;
        self.subs.retain(|sub| {
            let sub_track = format!(
                "session/{}/log/{}",
                convert::readable(sub.session.as_lossless()),
                sub.sub_id
            );
            if sub_track == track_id {
                subscriptions.remove(&epoch, &sub.sub_id);
                false
            } else {
                true
            }
        });
        self.drop_streams_for_track(track_id);
        let now = self.now();
        let decisions = self.connection.reset_track(track_id, now);
        self.apply(decisions, None);
    }

    fn handle_track_request(&mut self, request: TrackRequest) {
        let Some((track, request)) = self.dynamic_tracks.admit(request) else {
            return;
        };
        let source_epoch = self
            .shared
            .environment
            .services
            .identity
            .source_epoch
            .clone();
        match track {
            crate::tracks::TrackName::Index => {
                let Some(core) = self.shared.environment.services.core.clone() else {
                    request.reject(REQUEST_ERROR_DOES_NOT_EXIST, "core unavailable");
                    return;
                };
                let epoch = self.epoch.clone();
                let stop = self.dynamic_tracks.open(
                    &request,
                    &self.connection,
                    self.track_stop.subscribe(),
                );
                let publisher = request.accept(1);
                spawn_read_stream(crate::tracks::run_index_track(
                    publisher,
                    core,
                    epoch,
                    source_epoch,
                    false,
                    stop,
                ))
                .detach();
            }
            crate::tracks::TrackName::SessionLive(session_id) => {
                let Some(core) = self.shared.environment.services.core.clone() else {
                    request.reject(REQUEST_ERROR_INTERNAL_ERROR, "core unavailable");
                    return;
                };
                let Ok(id) = session::Id::new(session_id.as_str()) else {
                    request.reject(REQUEST_ERROR_DOES_NOT_EXIST, "invalid session id");
                    return;
                };
                let epoch = self.epoch.clone();
                let stop = self.dynamic_tracks.open(
                    &request,
                    &self.connection,
                    self.track_stop.subscribe(),
                );
                spawn_read_stream(async move {
                    let Some(request) = admit_session_track(request, &core, &id).await else {
                        return;
                    };
                    crate::tracks::run_session_live_track(
                        request,
                        core,
                        id,
                        epoch,
                        source_epoch,
                        None,
                        stop,
                    )
                    .await;
                })
                .detach();
            }
            crate::tracks::TrackName::SessionLog { session, sub_id } => {
                let Some(core) = self.shared.environment.services.core.clone() else {
                    request.reject(REQUEST_ERROR_INTERNAL_ERROR, "core unavailable");
                    return;
                };
                let Ok(id) = session::Id::new(session.as_str()) else {
                    request.reject(REQUEST_ERROR_DOES_NOT_EXIST, "invalid session id");
                    return;
                };
                let bound = self
                    .subs
                    .iter()
                    .position(|sub| sub.sub_id == sub_id && sub.session == id)
                    .map(|index| {
                        let sub = self.subs.remove(index);
                        self.shared
                            .environment
                            .subscriptions
                            .remove(&self.epoch, &sub.sub_id);
                        if sub.accepted {
                            let _ = self.connection.release_subscription(
                                &sub.sub_id,
                                ycoding_protocol::connection::Direction::Send,
                            );
                        }
                        (sub.initial_after, sub.follow)
                    });
                let epoch = self.epoch.clone();
                let stop = self.dynamic_tracks.open(
                    &request,
                    &self.connection,
                    self.track_stop.subscribe(),
                );
                match bound {
                    Some((after, follow)) => {
                        let publisher = request.accept(1);
                        spawn_read_stream(Box::pin(crate::tracks::run_session_log_track(
                            publisher,
                            core,
                            id,
                            sub_id,
                            after,
                            follow,
                            epoch,
                            source_epoch,
                            None,
                            stop,
                        )))
                        .detach();
                    }
                    None => {
                        spawn_read_stream(Box::pin(async move {
                            let Some(request) = admit_session_track(request, &core, &id).await
                            else {
                                return;
                            };
                            crate::tracks::run_session_log_track(
                                request.accept(1),
                                core,
                                id,
                                sub_id,
                                None,
                                false,
                                epoch,
                                source_epoch,
                                None,
                                stop,
                            )
                            .await;
                        }))
                        .detach();
                    }
                }
            }
            crate::tracks::TrackName::SessionInteraction {
                session,
                generation,
            } => {
                let Some(core) = self.shared.environment.services.core.clone() else {
                    request.reject(REQUEST_ERROR_INTERNAL_ERROR, "core unavailable");
                    return;
                };
                let Ok(id) = session::Id::new(session.as_str()) else {
                    request.reject(REQUEST_ERROR_DOES_NOT_EXIST, "invalid session id");
                    return;
                };
                spawn_read_stream(crate::tracks::run_session_interaction_track(
                    request,
                    core,
                    id,
                    generation,
                    self.epoch.clone(),
                    self.track_stop.subscribe(),
                ))
                .detach();
            }
            crate::tracks::TrackName::Bulk(transfer_id) => {
                let known = self
                    .transfers
                    .iter()
                    .any(|transfer| transfer.transfer_id == transfer_id)
                    || self.active_transfers.contains_key(&transfer_id);
                if !known {
                    request.reject(REQUEST_ERROR_DOES_NOT_EXIST, "transfer not found");
                    return;
                }
                let publisher = request.accept(3);
                self.bound_tracks
                    .insert(format!("bulk/{transfer_id}"), publisher);
            }
        }
    }

    fn consume(&mut self, ordinal: Option<u64>) {
        let Some(ordinal) = ordinal else {
            return self.fail(ProtocolError::Malformed);
        };
        let now = self.now();
        if let Err(error) = self
            .connection
            .consume(v5::LedgerClass::Normal, ordinal, now)
        {
            self.fail(error);
        }
    }

    fn dispatch(&mut self, request: v5::Request) {
        let shared = self.shared.clone();
        let Some(descriptor) = shared.dispatcher.descriptor(request.operation_id) else {
            return self.fail(ProtocolError::Malformed);
        };
        let mutation = descriptor.mutation == v5::MutationClass::Mutation as i32;
        let profile = descriptor.diagnostic_name == "cue.profile";
        let serialized = mutation
            && !matches!(
                descriptor.diagnostic_name.as_str(),
                "native.mcp.call"
                    | "session.interrupt"
                    | "session.turn.interrupt"
                    | "session.subagent.control"
                    | "session.remove"
            );
        let trace = Trace::start(descriptor);
        let lane = match &request.scope.target {
            Some(v5::scope::Target::Form(id)) if mutation => Some(format!("form:{id}")),
            Some(v5::scope::Target::GlobalForm(_)) if mutation => Some("global-form".into()),
            _ => ycoding_protocol::connection::mutation_lane(&request.scope).map(str::to_owned),
        };
        let request_id = request.request_id.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (permit, completions) = if mutation {
            (
                self.write_slots
                    .acquire(&descriptor.diagnostic_name)
                    .map(SlotPermit::Write),
                self.completions
                    .for_operation(true, &descriptor.diagnostic_name),
            )
        } else {
            (
                self.read_slots
                    .try_acquire_owned(1)
                    .ok()
                    .map(SlotPermit::Read),
                self.completions.read(),
            )
        };
        let unsettled = Unsettled {
            completions: completions.clone(),
            cancelled: cancelled.clone(),
            request_id: request_id.clone(),
            descriptor: descriptor.clone(),
        };
        let Some(permit) = permit else {
            let settled = unsettled.failure(ReadFailure::Worker(TaskError::Overloaded));
            if let Some(trace) = trace {
                trace.settled("local", &self.epoch, &request_id, Some(&settled));
            }
            self.pending_completions
                .push_back((request_id, settled, mutation));
            self.feed_completions();
            return;
        };
        let completions = completions.clone();
        let stashed = stash_log(&shared, &request);
        if let Some(scope) = stash_events(&shared, &request) {
            self.pending_events
                .insert(request.request_id.clone(), scope);
        }
        let job = {
            let cancelled = cancelled.clone();
            let connection_id = self.epoch.clone();
            let closed = self.closed.clone();
            async move {
                if cancelled.load(Ordering::Acquire) {
                    return;
                }
                let environment = shared.environment.clone();
                let request_id = request.request_id.clone();
                let result = shared
                    .dispatcher
                    .invoke_local(
                        environment,
                        connection_id.clone(),
                        request,
                        profile.then_some(cancelled),
                    )
                    .await;
                if closed.load(Ordering::Acquire) {
                    shared.environment.uploads.clear_connection(&connection_id);
                }
                drop(permit);
                let _ = completions.send((request_id, result)).await;
            }
        };
        let mut profile_abort = None;
        let abort = if profile {
            let (job, handle) = futures_util::future::abortable(job);
            profile_abort = Some(handle);
            self.lanes.submit(lane, job.map(drop), unsettled);
            None
        } else if serialized {
            self.lanes.submit(lane, job, unsettled);
            None
        } else if mutation {
            Some(offload(lane.as_deref(), job, unsettled))
        } else {
            Some(offload_read(lane.as_deref(), job, unsettled))
        };
        if let Some(stashed) = stashed {
            self.pending_logs.insert(request_id.clone(), stashed);
        }
        self.inflight.insert(
            request_id,
            Inflight {
                cancelled,
                profile_abort,
                abort,
                trace,
                mutation,
            },
        );
    }

    fn cancel(&mut self, target: &v5::cancel::Target, _mutation: bool) {
        let removed = self
            .active_transfers
            .iter()
            .filter_map(|(transfer_id, (request_id, _))| {
                let matches = match target {
                    v5::cancel::Target::RequestId(id) => request_id == id,
                    v5::cancel::Target::TransferId(id) => transfer_id == id,
                };
                matches.then(|| transfer_id.clone())
            })
            .collect::<Vec<_>>();
        self.transfers
            .retain(|transfer| !removed.contains(&transfer.transfer_id));
        for transfer_id in removed {
            self.active_transfers.remove(&transfer_id);
            if let Some(publisher) = self.bound_tracks.remove(&format!("bulk/{transfer_id}")) {
                publisher.end(PublishDoneCode::TrackEnded, "cancelled");
            }
        }
        let v5::cancel::Target::RequestId(request_id) = target else {
            return;
        };
        self.pending_logs.remove(request_id);
        self.pending_events.remove(request_id);
        self.cancel_pending_streams(request_id);
        self.pending_completions
            .retain(|(id, _, _)| id != request_id);
        let Some(inflight) = self.inflight.remove(request_id) else {
            return;
        };
        if let Some(trace) = inflight.trace {
            trace.abandoned("local", &self.epoch, request_id, "cancelled");
        }
        inflight.cancelled.store(true, Ordering::Release);
        if let Some(handle) = inflight.profile_abort {
            handle.abort();
        }
        if let Some(mut abort) = inflight.abort {
            abort.abort();
        } else {
            self.lanes.discard_cancelled();
        }
    }

    fn complete(&mut self, request_id: String, settled: Option<Settled>) {
        let Some(inflight) = self.inflight.remove(&request_id) else {
            return;
        };
        if let Some(abort) = inflight.abort {
            abort.detach();
        }
        if let Some(trace) = inflight.trace {
            trace.settled("local", &self.epoch, &request_id, settled.as_ref());
        }
        let Some(settled) = settled else {
            return self.fail(ProtocolError::Direction);
        };
        let settled = if let Settled::Bulk(bulk) | Settled::Asset { bulk, .. } = &settled
            && self
                .active_transfers
                .values()
                .map(|(_, bytes)| *bytes)
                .chain(self.pending_completions.iter().filter_map(
                    |(_, response, _)| match response {
                        Settled::Bulk(bulk) | Settled::Asset { bulk, .. } => Some(bulk.body.len()),
                        Settled::Result(_) => None,
                    },
                ))
                .sum::<usize>()
                .saturating_add(bulk.body.len())
                > limits::BULK_MESSAGE_BYTES as usize
        {
            let Some(descriptor) = self.shared.dispatcher.descriptor(bulk.operation_id) else {
                return self.fail(ProtocolError::Direction);
            };
            Settled::Result(v5::Result {
                request_id: request_id.clone(),
                operation_id: bulk.operation_id,
                settlement: descriptor.settlement,
                outcome: Some(v5::result::Outcome::Error(
                    Failure::Unavailable("bulk transfer backlog is full".into())
                        .payload(descriptor),
                )),
            })
        } else {
            settled
        };
        self.pending_completions
            .push_back((request_id, settled, inflight.mutation));
        self.feed_completions();
    }

    fn push_transfer(&mut self, bulk: Bulk) {
        let transfer_id = format!("t{}", self.next_transfer);
        self.next_transfer += 1;
        self.active_transfers.insert(
            transfer_id.clone(),
            (bulk.request_id.clone(), bulk.body.len()),
        );
        self.transfers.push_back(Transfer {
            bulk,
            transfer_id,
            started: false,
            offset: 0,
            index: 0,
        });
    }

    fn settled_priority(&self, settled: &Settled) -> ycoding_protocol::connection::RequestPriority {
        let operation_id = match settled {
            Settled::Result(result)
            | Settled::Asset {
                metadata: result, ..
            } => result.operation_id,
            Settled::Bulk(bulk) => bulk.operation_id,
        };
        self.shared
            .dispatcher
            .descriptor(operation_id)
            .map(|descriptor| {
                ycoding_protocol::connection::request_priority(&descriptor.diagnostic_name)
            })
            .unwrap_or(ycoding_protocol::connection::RequestPriority::Ordinary)
    }

    fn feed_completions(&mut self) {
        let mut skipped = 0usize;
        while skipped < self.pending_completions.len() && self.close.is_none() {
            let mut best = None;
            for index in 0..(self.pending_completions.len() - skipped) {
                let priority = self.settled_priority(&self.pending_completions[index].1);
                let rank = self.response_turns.rank(priority);
                if best.is_none_or(|(best_rank, _)| rank > best_rank) {
                    best = Some((rank, index));
                }
            }
            let Some((_, index)) = best else {
                break;
            };
            let (request_id, settled, mutation) = self.pending_completions.remove(index).unwrap();
            let priority = self.settled_priority(&settled);
            let (result, bulk) = match settled {
                Settled::Bulk(bulk) => {
                    self.push_transfer(bulk);
                    continue;
                }
                Settled::Asset { metadata, bulk } => (metadata, Some(bulk)),
                Settled::Result(result) => (result, None),
            };
            let reserved = self.reserve(
                v5::LedgerClass::Normal,
                v5::frame::Body::Result(result.clone()),
            );
            let headroom = normal_response_headroom(priority);
            if self.connection.can_fit_normal_result(&result, reserved)
                && !self.connection.has_normal_headroom(reserved, headroom)
            {
                let settled = match bulk {
                    Some(bulk) => Settled::Asset {
                        metadata: result,
                        bulk,
                    },
                    None => Settled::Result(result),
                };
                self.pending_completions
                    .push_back((request_id, settled, mutation));
                skipped += 1;
                continue;
            }
            let now = self.now();
            match self.connection.respond(result.clone(), reserved, now) {
                Ok(()) => {
                    self.response_turns.record(priority);
                    if let Some(bulk) = bulk {
                        self.push_transfer(bulk);
                    } else {
                        self.subscribe(request_id, &result);
                    }
                }
                Err(ProtocolError::Unknown) => {}
                Err(ProtocolError::Limit) => {
                    if self.connection.can_fit_normal_result(&result, reserved) {
                        let settled = match bulk {
                            Some(bulk) => Settled::Asset {
                                metadata: result,
                                bulk,
                            },
                            None => Settled::Result(result),
                        };
                        self.pending_completions
                            .push_back((request_id, settled, mutation));
                        skipped += 1;
                        continue;
                    }
                    let Some(descriptor) = self.shared.dispatcher.descriptor(result.operation_id)
                    else {
                        self.fail(ProtocolError::Direction);
                        continue;
                    };
                    let failure = v5::Result {
                        request_id: result.request_id,
                        operation_id: result.operation_id,
                        settlement: result.settlement,
                        outcome: Some(v5::result::Outcome::Error(
                            Failure::Unavailable("Response exceeds connection wire limit".into())
                                .payload(descriptor),
                        )),
                    };
                    let reserved = self.reserve(
                        v5::LedgerClass::Normal,
                        v5::frame::Body::Result(failure.clone()),
                    );
                    if !self.connection.can_fit_normal_result(&failure, reserved) {
                        self.fail(ProtocolError::Limit);
                        continue;
                    }
                    self.pending_completions
                        .insert(index, (request_id, Settled::Result(failure), mutation));
                }
                Err(error) => self.fail(error),
            }
        }
    }

    fn reserve(&self, ledger: v5::LedgerClass, body: v5::frame::Body) -> u64 {
        v5::Frame {
            revision: 5,
            connection_epoch: Some(self.epoch.clone()),
            ledger: Some(ledger as i32),
            delivery_ordinal: Some(u64::MAX),
            tiny_consumed_through: Some(u64::MAX),
            body: Some(body),
        }
        .encoded_len() as u64
    }

    fn feed_transfers(&mut self) {
        let mut idle = 0;
        while idle < self.transfers.len() && self.close.is_none() {
            match self.advance_transfer() {
                Progress::Blocked => idle += 1,
                Progress::Live => idle = 0,
                Progress::Done => {
                    self.transfers.pop_front();
                    idle = 0;
                    continue;
                }
                Progress::Failed(error) => self.fail(error),
            }
            if !self.transfers.is_empty() {
                self.transfers.rotate_left(1);
            }
        }
    }

    fn advance_transfer(&mut self) -> Progress {
        let piece_bytes = limits::BULK_PIECE_BYTES as usize;
        let now = self.now();
        let transfer = &self.transfers[0];
        let length = transfer.bulk.body.len();
        let (ledger, body) = if !transfer.started {
            (
                v5::LedgerClass::Normal,
                v5::frame::Body::BulkStart(v5::BulkStart {
                    request_id: transfer.bulk.request_id.clone(),
                    transfer_id: transfer.transfer_id.clone(),
                    operation_id: transfer.bulk.operation_id,
                    type_name: transfer.bulk.type_name.clone(),
                    content_kind: transfer.bulk.content_kind as i32,
                    byte_count: length as u64,
                    chunk_count: length.div_ceil(piece_bytes) as u32,
                }),
            )
        } else if transfer.offset < length {
            let end = (transfer.offset + piece_bytes).min(length);
            (
                v5::LedgerClass::Bulk,
                v5::frame::Body::BulkPiece(v5::BulkPiece {
                    transfer_id: transfer.transfer_id.clone(),
                    index: transfer.index,
                    offset: transfer.offset as u64,
                    data: transfer.bulk.body[transfer.offset..end].to_vec(),
                }),
            )
        } else {
            (
                v5::LedgerClass::Normal,
                v5::frame::Body::BulkEnd(v5::BulkEnd {
                    transfer_id: transfer.transfer_id.clone(),
                    byte_count: length as u64,
                    outcome: Some(v5::bulk_end::Outcome::Success(v5::Empty {})),
                }),
            )
        };
        let ending = matches!(body, v5::frame::Body::BulkEnd(_));
        let reserved = self.reserve(ledger, body.clone());
        if ledger == v5::LedgerClass::Normal {
            let priority = operation_priority(self.transfers[0].bulk.operation_id);
            if !self
                .connection
                .has_normal_headroom(reserved, normal_response_headroom(priority))
            {
                return Progress::Blocked;
            }
        }
        match self.connection.enqueue(body, reserved, now) {
            Ok(()) if ending => Progress::Done,
            Ok(()) => {
                let transfer = &mut self.transfers[0];
                if transfer.started {
                    transfer.offset = (transfer.offset + piece_bytes).min(length);
                    transfer.index += 1;
                }
                transfer.started = true;
                Progress::Live
            }
            Err(ProtocolError::Limit) => Progress::Blocked,
            Err(error) => Progress::Failed(error),
        }
    }

    fn subscribe(&mut self, request_id: String, result: &v5::Result) {
        if Some(result.operation_id) == self.shared.dispatcher.operation_id("event.subscribe") {
            return self.open_event_stream(request_id, result);
        }
        if Some(result.operation_id) == self.shared.dispatcher.operation_id("index.subscribe") {
            return self.open_index_stream(request_id, result);
        }
        if Some(result.operation_id) != self.shared.dispatcher.operation_id("session.log") {
            return;
        }
        let params = self.pending_logs.remove(&request_id);
        let Some(v5::result::Outcome::Success(payload)) = &result.outcome else {
            return;
        };
        let Ok(answer) = v5::SessionLogResult::decode(payload.payload.as_slice()) else {
            return;
        };
        let Ok(sub) = convert::domain(&answer.subscription_id)
            .map_err(|_| ())
            .and_then(|id| id.to_utf8().map_err(|_| ()))
        else {
            return;
        };
        let Some(params) = params else {
            return;
        };
        self.shared
            .environment
            .subscriptions
            .arm(&self.epoch, sub.clone());
        if params.follow {
            self.ensure_follow_feed();
        }
        self.subs.push(LiveSub {
            request_id,
            sub_id: sub,
            session: params.session,
            scope: params.scope,
            initial_after: params.after,
            next: params.after,
            follow: params.follow,
            accepted: false,
            result_handed: false,
            dirty: true,
            synced: false,
            last_created_ms: 0,
            page: LogPage::Idle,
        });
    }

    fn note_handed(&mut self, decisions: &[Decision]) {
        for decision in decisions {
            let Decision::Send(frame) = decision else {
                continue;
            };
            let Some(v5::frame::Body::Result(result)) = &frame.body else {
                continue;
            };
            for sub in self.subs.iter_mut() {
                if sub.request_id == result.request_id {
                    sub.result_handed = true;
                }
            }
            self.note_stream_handed(&result.request_id);
        }
    }

    async fn stream_read_ready(&mut self) {
        std::future::poll_fn(|cx| {
            for sub in &mut self.subs {
                if let LogPage::Loading(job) = &mut sub.page
                    && let Poll::Ready(result) = std::pin::Pin::new(job).poll(cx)
                {
                    sub.page = LogPage::Ready(
                        result.unwrap_or(Err(ycoding_core::ycoding_store::Error::Rejected(
                            "Session log worker failed",
                        ))),
                        0,
                    );
                    return Poll::Ready(());
                }
            }
            if self
                .streams
                .iter_mut()
                .any(|stream| stream.poll_encoding(cx))
            {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }

    fn feed_subs(&mut self) {
        self.drain_follow_feed();
        let mut position = 0;
        while position < self.subs.len() && self.close.is_none() {
            match self.advance_sub(position) {
                Progress::Blocked | Progress::Live => position += 1,
                Progress::Done => {
                    self.subs.remove(position);
                }
                Progress::Failed(error) => {
                    if self.connection.is_closed() {
                        self.fail_with(Close {
                            code: 1002,
                            category: error,
                        });
                    } else {
                        tracing::warn!(connection = %self.epoch, cause = "subscription_failure", "event stream ended");
                        let sub = self.subs.remove(position);
                        self.shared
                            .environment
                            .subscriptions
                            .remove(&self.epoch, &sub.sub_id);
                        if sub.accepted {
                            let _ = self.connection.release_subscription(
                                &sub.sub_id,
                                ycoding_protocol::connection::Direction::Send,
                            );
                        }
                    }
                }
            }
        }
        if !self.subs.iter().any(|sub| sub.follow) {
            self.follow = None;
        }
    }

    fn advance_sub(&mut self, position: usize) -> Progress {
        if self
            .shared
            .environment
            .subscriptions
            .ended(&self.epoch, &self.subs[position].sub_id)
            == Some(true)
        {
            if !self.subs[position].accepted {
                let sub_id = self.subs[position].sub_id.clone();
                self.shared
                    .environment
                    .subscriptions
                    .remove(&self.epoch, &sub_id);
                return Progress::Done;
            }
            return self.end_sub(position);
        }
        if !self.subs[position].accepted {
            if !self.subs[position].result_handed {
                return Progress::Blocked;
            }
            let (request_id, sub_id, scope) = {
                let sub = &self.subs[position];
                (
                    sub.request_id.clone(),
                    sub.sub_id.clone(),
                    sub.scope.clone(),
                )
            };
            match self.accept_stream(&request_id, &sub_id, &scope) {
                Ok(true) => self.subs[position].accepted = true,
                Ok(false) => return Progress::Blocked,
                Err(ProtocolError::Limit) => {
                    tracing::warn!(connection = %self.epoch, cause = "subscription_limit", "event stream ended");
                    let now = self.now();
                    if let Err(error) =
                        self.connection
                            .accept_subscription_for_end(&request_id, sub_id, scope, now)
                    {
                        return Progress::Failed(error);
                    }
                    self.subs[position].accepted = true;
                    return self.end_sub(position);
                }
                Err(error) => return Progress::Failed(error),
            }
        }
        let sub = &mut self.subs[position];
        match &sub.page {
            LogPage::Idle if sub.dirty => {
                let Some(core) = &self.shared.environment.services.core else {
                    return self.end_sub(position);
                };
                let sessions = core.sessions.clone();
                let session = sub.session.clone();
                let next = sub.next;
                sub.dirty = false;
                sub.page = LogPage::Loading(ycoding_core::exec::spawn_read_blocking(move || {
                    sessions.log(&session, next, LOG_PAGE)
                }));
                Progress::Blocked
            }
            LogPage::Idle => Progress::Live,
            LogPage::Loading(_) => Progress::Blocked,
            LogPage::Ready(_, _) => self.emit_page(position),
            LogPage::Ending => self.end_sub(position),
        }
    }

    fn emit_page(&mut self, position: usize) -> Progress {
        let (session, scope, sub_id, follow) = {
            let sub = &self.subs[position];
            (
                sub.session.clone(),
                sub.scope.clone(),
                sub.sub_id.clone(),
                sub.follow,
            )
        };
        let LogPage::Ready(page_result, mut offset) = std::mem::take(&mut self.subs[position].page)
        else {
            unreachable!();
        };
        let page = match page_result {
            Ok(page) => page,
            Err(ycoding_core::ycoding_store::Error::Domain {
                kind: "not_found", ..
            }) => {
                return self.end_sub(position);
            }
            Err(_) => {
                tracing::warn!(
                    connection = %self.epoch,
                    subscription = %sub_id,
                    "event stream ended because its Session log could not be read"
                );
                return self.end_sub(position);
            }
        };
        while let Some(entry) = page.events.get(offset) {
            let versioned = format!(
                "{}.{}",
                entry.event.0.event_type.as_str().unwrap_or(""),
                entry.version
            );
            if log::excluded(&versioned) {
                self.subs[position].next = Some(entry.seq);
                offset += 1;
                continue;
            }
            let record = match log::record(entry, &session, &self.source_epoch()) {
                Ok(record) => record,
                Err(error) => {
                    tracing::warn!(
                        connection = %self.epoch,
                        subscription = %sub_id,
                        event_type = entry.event.0.event_type.as_str().unwrap_or("unreadable"),
                        reason = error.0,
                        "event stream ended because an event has no wire shape"
                    );
                    return self.end_sub(position);
                }
            };
            match self.emit(&scope, &sub_id, &record) {
                Ok(()) => {
                    self.subs[position].next = Some(entry.seq);
                    self.subs[position].last_created_ms = record.created_ms;
                    offset += 1;
                }
                Err(ProtocolError::Limit) if !self.connection.is_closed() => {
                    self.subs[position].page = LogPage::Ready(Ok(page), offset);
                    return Progress::Blocked;
                }
                Err(ProtocolError::UnsupportedVariant) => {
                    tracing::warn!(
                        connection = %self.epoch,
                        subscription = %sub_id,
                        event_type = versioned,
                        sequence = entry.seq,
                        "log stream ended because the event requires a track transfer"
                    );
                    return self.end_sub(position);
                }
                Err(_) if !self.connection.is_closed() => {
                    tracing::warn!(connection = %self.epoch, cause = "event_encoding", "event stream ended");
                    return self.end_sub(position);
                }
                Err(error) => return Progress::Failed(error),
            }
        }
        if page.events.len() >= LOG_PAGE {
            self.subs[position].dirty = true;
            // A full page can contain only filtered events and yield no outbound frame.
            self.wake.wake();
            return Progress::Live;
        }
        if !self.subs[position].synced {
            let watermark = page.watermark;
            let created_ms = self.subs[position].last_created_ms;
            match self.emit_synced(&scope, &sub_id, &session, watermark, created_ms) {
                Ok(()) => self.subs[position].synced = true,
                Err(ProtocolError::Limit) if !self.connection.is_closed() => {
                    self.subs[position].page = LogPage::Ready(Ok(page), offset);
                    return Progress::Blocked;
                }
                Err(_) if !self.connection.is_closed() => {
                    tracing::warn!(connection = %self.epoch, cause = "sync_encoding", "event stream ended");
                    return self.end_sub(position);
                }
                Err(error) => return Progress::Failed(error),
            }
        }
        if follow {
            if self.subs[position].dirty {
                self.wake.wake();
            }
            return Progress::Live;
        }
        self.end_sub(position)
    }

    fn emit(
        &mut self,
        scope: &v5::Scope,
        sub_id: &str,
        record: &log::Record,
    ) -> Result<(), ProtocolError> {
        let now = self.now();
        self.connection.enqueue_event(
            v5::EventRecord {
                event_id: record.event_id.clone(),
                created_ms: record.created_ms,
                durable: Some(v5::DurablePosition {
                    aggregate_id: durable_aggregate(scope, sub_id),
                    sequence: record.seq,
                    version: record.version,
                }),
                event: v5::TypedPayload {
                    type_name: v5::SessionLogItem::full_name(),
                    payload: record.item.encode_to_vec(),
                },
            },
            EventMetadata {
                subscription_id: sub_id.into(),
                scope: scope.clone(),
                source_epoch: self
                    .shared
                    .environment
                    .services
                    .identity
                    .source_epoch
                    .clone(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            now,
        )
    }

    fn emit_synced(
        &mut self,
        scope: &v5::Scope,
        sub_id: &str,
        session: &session::Id,
        watermark: Option<i64>,
        created_ms: i64,
    ) -> Result<(), ProtocolError> {
        let item = log::synced(session, watermark, &self.source_epoch());
        let now = self.now();
        self.connection.enqueue_event(
            v5::EventRecord {
                event_id: format!("log-synced-{}", watermark.unwrap_or(-1)),
                created_ms,
                durable: Some(v5::DurablePosition {
                    aggregate_id: durable_aggregate(scope, sub_id),
                    sequence: watermark.map(|watermark| watermark as u64).unwrap_or(0),
                    version: 1,
                }),
                event: v5::TypedPayload {
                    type_name: v5::SessionLogItem::full_name(),
                    payload: item.encode_to_vec(),
                },
            },
            EventMetadata {
                subscription_id: sub_id.into(),
                scope: scope.clone(),
                source_epoch: self
                    .shared
                    .environment
                    .services
                    .identity
                    .source_epoch
                    .clone(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            now,
        )
    }

    fn end_sub(&mut self, position: usize) -> Progress {
        self.subs[position].page = LogPage::Ending;
        let sub_id = self.subs[position].sub_id.clone();
        self.end_stream(&sub_id)
    }

    fn source_epoch(&self) -> LosslessString {
        LosslessString::from(
            self.shared
                .environment
                .services
                .identity
                .source_epoch
                .as_str(),
        )
    }

    fn fail(&mut self, error: ProtocolError) {
        let decisions = self.connection.close(error);
        self.apply(decisions, None);
    }

    fn fail_with(&mut self, close: Close) {
        self.close.get_or_insert(close);
    }

    fn finish(&mut self) {
        self.closed.store(true, Ordering::Release);
        let _ = self.track_stop.send_replace(true);
        for (_, publisher) in self.bound_tracks.drain() {
            publisher.end(PublishDoneCode::GoingAway, "connection closing");
        }
        self.active_transfers.clear();
        for (request_id, inflight) in self.inflight.drain() {
            if let Some(trace) = inflight.trace {
                trace.abandoned("local", &self.epoch, &request_id, "connection_closed");
            }
            inflight.cancelled.store(true, Ordering::Release);
            if let Some(handle) = inflight.profile_abort {
                handle.abort();
            }
            if let Some(mut abort) = inflight.abort {
                abort.abort();
            }
        }
        self.lanes.discard_cancelled();
        self.pending_logs.clear();
        self.pending_events.clear();
        self.pending_completions.clear();
        self.shared.environment.subscriptions.release(&self.epoch);
        self.shared
            .environment
            .uploads
            .clear_connection(&self.epoch);
        self.subs.clear();
        self.streams.clear();
        self.follow = None;
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.shared.dispatcher.forget_peer(&self.epoch);
        self.finish();
    }
}

async fn admit_session_track(
    request: TrackRequest,
    core: &crate::Core,
    id: &session::Id,
) -> Option<TrackRequest> {
    match core.sessions.get_cached_async(id).await {
        Ok(Some(_)) => return Some(request),
        Ok(None) => request.reject(REQUEST_ERROR_DOES_NOT_EXIST, "session not found"),
        Err(_) => request.reject(REQUEST_ERROR_INTERNAL_ERROR, "session store unavailable"),
    }
    None
}

fn stash_log(shared: &Arc<Shared>, request: &v5::Request) -> Option<PendingLog> {
    let descriptor = shared.dispatcher.descriptor(request.operation_id)?;
    if descriptor.diagnostic_name != "session.log" {
        return None;
    }
    let query = decode_strict::<v5::SessionLogRequest>(&request.payload).ok()?;
    let session = convert::domain(&query.params.session_id)
        .ok()
        .and_then(|id| session::Id::decode(&JsonValue::String(id)).ok())?;
    let after = query.query.after.map(|after| after as i64);
    if after.is_some_and(|after| !(0..=9_007_199_254_740_991).contains(&after)) {
        return None;
    }
    Some(PendingLog {
        session,
        after,
        follow: query.query.follow.unwrap_or(false),
        scope: request.scope.clone(),
    })
}

fn stash_events(shared: &Arc<Shared>, request: &v5::Request) -> Option<v5::Scope> {
    let descriptor = shared.dispatcher.descriptor(request.operation_id)?;
    if descriptor.diagnostic_name != "event.subscribe" {
        return None;
    }
    decode_strict::<v5::EventSubscribeRequest>(&request.payload)
        .ok()
        .map(|query| query.scope)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Configuration, Core, Identity, LocalAuth, Services, SnapshotSettings,
        dispatch::CompletionReceivers, handlers, server::test_shared,
    };
    use std::path::PathBuf;
    use ycoding_core::{
        process::guardrails::{Limits, Settings},
        resources::agent,
        session::{execution, run_coordinator, store::Service as SessionStore},
        ycoding_schema::{ObjectEncoder, location, project, schema::AbsolutePath},
        ycoding_store::{
            Metadata, Options, Store, native, project as store_project, session::NewEvent,
        },
    };
    use ycoding_protocol::{
        OPERATIONS,
        connection::{Budgets, Outcome},
    };

    struct NoLocations;

    impl execution::Locations for NoLocations {
        fn get(
            &self,
            _: &session::Info,
        ) -> Result<Arc<dyn execution::Runner>, run_coordinator::Error> {
            Err(run_coordinator::Error::Closed)
        }
    }

    struct Harness {
        driver: Driver,
        client: Connection,
        results: CompletionReceivers<(String, Option<Settled>)>,
        _store: Store,
    }

    fn transfer_all(from: &mut Connection, to: &mut Connection) {
        while let Some(prepared) = from.prepare_handoff(0) {
            let bytes = prepared.frame().encode_to_vec();
            let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
            from.handoff(prepared, bytes.len() as u64, 0).unwrap();
            let token = to.admit_incoming(bytes.len() as u64).unwrap();
            to.accept_incoming(&token, frame, 0).unwrap();
        }
    }

    fn reserve_client(epoch: &str, ledger: v5::LedgerClass, body: v5::frame::Body) -> u64 {
        v5::Frame {
            revision: 5,
            connection_epoch: Some(epoch.into()),
            ledger: Some(ledger as i32),
            delivery_ordinal: Some(u64::MAX),
            tiny_consumed_through: Some(u64::MAX),
            body: Some(body),
        }
        .encoded_len() as u64
    }

    fn global_scope() -> v5::Scope {
        v5::Scope {
            target: Some(v5::scope::Target::Global(v5::Empty {})),
        }
    }

    fn session_scope(id: &str) -> v5::Scope {
        v5::Scope {
            target: Some(v5::scope::Target::Session(id.into())),
        }
    }

    fn machine_scope() -> v5::Scope {
        v5::Scope {
            target: Some(v5::scope::Target::Machine(v5::Empty {})),
        }
    }

    impl Harness {
        fn new(server_budgets: Budgets, client_budgets: Budgets) -> Self {
            Self::new_with_dispatcher(
                server_budgets,
                client_budgets,
                handlers::standard().unwrap(),
            )
        }

        fn new_with_dispatcher(
            server_budgets: Budgets,
            client_budgets: Budgets,
            dispatcher: crate::dispatch::Dispatcher,
        ) -> Self {
            let store = Store::disposable(
                Options::core(),
                native::catalog(native::DatabaseKind::Core),
                Metadata::new([7; 16], 1),
            )
            .unwrap();
            let client_store = store.client();
            let execution = execution::Execution::global().unwrap_or_else(|| {
                execution::Execution::install(
                    SessionStore::new(client_store.clone()),
                    Arc::new(NoLocations),
                    ycoding_core::job::Jobs::new(),
                    None,
                )
                .unwrap_or_else(|_| execution::Execution::global().unwrap())
            });
            let mut build = agent::empty("build".into());
            build.permissions = vec![ycoding_core::ycoding_schema::permission::Rule {
                action: "*".into(),
                resource: "*".into(),
                effect: ycoding_core::ycoding_schema::permission::Effect("ask".into()),
            }];
            let configuration = Configuration {
                agents: Arc::new(agent::Service::new(vec![build])),
                publisher: Arc::new(|_| Ok(())),
                helpers: None,
                guardrails: Settings {
                    workdir: "/synthetic".into(),
                    custom: Arc::new(Vec::new),
                    enabled: true,
                    limits: Limits::default(),
                },
                snapshots: SnapshotSettings {
                    git: Arc::new(ycoding_core::platform::git::Service::new(1024)),
                    data: PathBuf::from("/synthetic"),
                    enabled: false,
                },
            };
            let core = Core::new(
                client_store,
                execution,
                configuration,
                ycoding_core::generation_activity::Service::new(0, 0),
                PathBuf::from("/synthetic"),
            );
            let services = Services {
                identity: Identity {
                    version: "test".into(),
                    pid: 1,
                    source_epoch: "source-test".into(),
                },
                auth: LocalAuth::disabled(),
                cors: vec![],
                budgets: server_budgets.clone(),
                core: Some(core),
            };
            let shared = test_shared(services, dispatcher);
            let epoch = "epoch-test".to_owned();
            let event_types = BTreeSet::from([
                v5::SessionLogItem::full_name(),
                v5::PublicEvent::full_name(),
                v5::IndexNotice::full_name(),
            ]);
            let mut server_conn = Connection::new(
                Config {
                    local_role: v5::PeerRole::Server,
                    peer_role: v5::PeerRole::LocalClient,
                    source_epoch: "source-test".into(),
                    connection_epoch: epoch.clone(),
                    budgets: server_budgets,
                    authorized_sessions: BTreeSet::new(),
                    authorized_workspaces: BTreeSet::new(),
                    reservation: None,
                    event_types: event_types.clone(),
                    tracks: false,
                },
                shared.dispatcher.descriptors(),
                0,
            )
            .unwrap();
            let mut client_conn = Connection::new(
                Config {
                    local_role: v5::PeerRole::LocalClient,
                    peer_role: v5::PeerRole::Server,
                    source_epoch: "source-test".into(),
                    connection_epoch: epoch.clone(),
                    budgets: client_budgets,
                    authorized_sessions: BTreeSet::new(),
                    authorized_workspaces: BTreeSet::new(),
                    reservation: None,
                    event_types,
                    tracks: false,
                },
                OPERATIONS.clone(),
                0,
            )
            .unwrap();
            client_conn.start(0).unwrap();
            for _ in 0..8 {
                transfer_all(&mut client_conn, &mut server_conn);
                transfer_all(&mut server_conn, &mut client_conn);
            }
            let (completions, results) = completion_channels(limits::PENDING_REQUESTS as usize * 2);
            let (track_stop, _) = watch::channel(false);
            let driver = Driver {
                connection: server_conn,
                shared,
                epoch,
                tracks: false,
                peer_contract: None,
                closed: Arc::new(AtomicBool::new(false)),
                started: Instant::now(),
                inflight: HashMap::new(),
                read_slots: Arc::new(Semaphore::new(limits::PENDING_REQUESTS as usize)),
                write_slots: WriteSlots::new(),
                lanes: Lanes::default(),
                completions,
                close: None,
                pending_completions: VecDeque::new(),
                response_turns: ycoding_protocol::connection::RequestTurns::default(),
                transfers: VecDeque::new(),
                active_transfers: HashMap::new(),
                next_transfer: 1,
                pending_logs: HashMap::new(),
                subs: Vec::new(),
                pending_events: HashMap::new(),
                streams: Vec::new(),
                follow: None,
                wake: Arc::new(WaitQueue::new()),
                track_stop,
                dynamic_tracks: crate::tracks::DynamicTracks::default(),
                bound_tracks: HashMap::new(),
            };
            Self {
                driver,
                client: client_conn,
                results,
                _store: store,
            }
        }

        fn core(&self) -> &Core {
            self.driver
                .shared
                .environment
                .services
                .core
                .as_ref()
                .unwrap()
        }

        async fn seed_session(&self, id: &str) -> session::Id {
            let _ = self
                ._store
                .submit(|tx| {
                    store_project::ProjectTable::insert(
                        tx,
                        &store_project::Project {
                            id: "prj_test".into(),
                            worktree: "/synthetic".into(),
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
                    )
                })
                .unwrap()
                .await;
            let id = session::Id::new(id).unwrap();
            let project = project::Id::new("prj_test").unwrap();
            let location = location::Ref {
                directory: AbsolutePath::new("/synthetic").unwrap(),
                workspace_id: None,
            };
            let event = NewEvent {
                id: format!("evt_seed_{}", convert::readable(id.as_lossless())).into(),
                aggregate_id: id.as_lossless().clone(),
                created: 1_000,
                type_: "session.created.2".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", &id)
                    .field("projectID", &project)
                    .field("scope", &session::Scope::Bound)
                    .field("location", &location)
                    .field("title", &LosslessString::from("Seeded"))
                    .field("created", &1_000.0)
                    .finish(),
            };
            self.core().sessions.create(event).await.unwrap();
            id
        }

        fn send_request(&mut self, operation: &str, scope: v5::Scope, payload: Vec<u8>) -> String {
            let op_id = self
                .driver
                .shared
                .dispatcher
                .operation_id(operation)
                .unwrap();
            let now = self.driver.now();
            let reserve = reserve_client(
                &self.driver.epoch,
                v5::LedgerClass::Normal,
                v5::frame::Body::Request(v5::Request {
                    request_id: "999999".into(),
                    operation_id: op_id,
                    scope: scope.clone(),
                    payload: payload.clone(),
                }),
            );
            let request_id = self
                .client
                .request(op_id, scope, payload, reserve, now)
                .unwrap_or_else(|error| panic!("send_request({operation}) failed: {error:?}"));
            self.flush_client_to_driver();
            request_id
        }

        fn flush_client_to_driver(&mut self) {
            let now = self.driver.now();
            while let Some(prepared) = self.client.prepare_handoff(now) {
                let bytes = prepared.frame().encode_to_vec();
                self.client
                    .handoff(prepared, bytes.len() as u64, now)
                    .unwrap();
                self.driver.receive(&bytes);
            }
        }

        fn deliver_to_client(&mut self, frames: &[Vec<u8>]) -> Vec<(Option<u64>, Vec<Decision>)> {
            let now = self.driver.now();
            let mut delivered = Vec::new();
            for bytes in frames {
                let token = self.client.admit_incoming(bytes.len() as u64).unwrap();
                let frame = decode_strict::<v5::Frame>(bytes).unwrap();
                let ordinal = frame.delivery_ordinal;
                let decisions = self.client.accept_incoming(&token, frame, now).unwrap();
                delivered.push((ordinal, decisions));
            }
            delivered
        }

        fn deliver_server_get_results(
            &mut self,
            frames: &[Vec<u8>],
            expected_len: usize,
            consume: bool,
        ) -> Vec<String> {
            let mut settled = Vec::new();
            for (ordinal, decisions) in self.deliver_to_client(frames) {
                for decision in decisions {
                    if let Decision::Settled {
                        request_id,
                        outcome: Outcome::Success { payload, .. },
                    } = decision
                    {
                        let decoded =
                            v5::ServerGetResult::decode(payload.payload.as_slice()).unwrap();
                        assert_eq!(
                            convert::domain(&decoded.urls.items[0])
                                .unwrap()
                                .to_utf8()
                                .unwrap()
                                .len(),
                            expected_len
                        );
                        settled.push(request_id);
                        if consume && let Some(ordinal) = ordinal {
                            let now = self.driver.now();
                            self.client
                                .consume(v5::LedgerClass::Normal, ordinal, now)
                                .unwrap();
                        }
                    }
                }
            }
            if consume {
                self.flush_client_to_driver();
            }
            settled
        }
    }

    fn subscription_id_from_event_result(settled: &Option<Settled>) -> String {
        let Some(Settled::Result(result)) = settled else {
            panic!("expected inline result");
        };
        let Some(v5::result::Outcome::Success(payload)) = &result.outcome else {
            panic!("expected success payload");
        };
        let decoded = v5::EventSubscribeResult::decode(payload.payload.as_slice()).unwrap();
        convert::domain(&decoded.subscription_id)
            .unwrap()
            .to_utf8()
            .unwrap()
    }

    fn subscription_id_from_log_result(settled: &Option<Settled>) -> String {
        let Some(Settled::Result(result)) = settled else {
            panic!("expected inline result");
        };
        let Some(v5::result::Outcome::Success(payload)) = &result.outcome else {
            panic!("expected success payload");
        };
        let decoded = v5::SessionLogResult::decode(payload.payload.as_slice()).unwrap();
        convert::domain(&decoded.subscription_id)
            .unwrap()
            .to_utf8()
            .unwrap()
    }

    fn inline_server_get_result(request_id: &str, op_id: u32, payload_len: usize) -> Settled {
        let result = v5::ServerGetResult {
            urls: v5::ServerGetResultUrls {
                items: vec![convert::text(&"x".repeat(payload_len))],
            },
        };
        Settled::Result(v5::Result {
            request_id: request_id.into(),
            operation_id: op_id,
            settlement: v5::Settlement::Completed as i32,
            outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
                type_name: v5::ServerGetResult::full_name(),
                payload: result.encode_to_vec(),
            })),
        })
    }

    #[derive(Clone, Default)]
    struct Logs(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Logs {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn critical_writes_reservations_restore_after_each_class_releases() {
        let slots = WriteSlots::new();
        let mut ordinary: Vec<_> = (0..24)
            .map(|_| slots.acquire("session.rename").unwrap())
            .collect();
        assert!(slots.acquire("session.form.create").is_none());
        let intent: Vec<_> = (0..4)
            .map(|_| slots.acquire("session.switchModel").unwrap())
            .collect();
        assert!(slots.acquire("session.prompt").is_none());
        for operation in [
            "session.guardrail.request.reply",
            "session.guardrail.request.cancel",
            "session.guardrail.request.retry",
            "session.permission.reject",
            "session.form.reply",
            "session.form.cancel",
            "session.question.reject",
            "session.review.decide",
            "session.autonomy.set",
            "session.turn.interrupt",
        ] {
            let decisions: Vec<_> = (0..4).map(|_| slots.acquire(operation).unwrap()).collect();
            assert_eq!(slots.available_permits(), 0, "{operation}");
            assert!(slots.acquire(operation).is_none());
            drop(ordinary.pop().unwrap());
            ordinary.push(slots.acquire("session.rename").unwrap());
            drop(decisions);
        }
        drop(intent);
        drop(ordinary);
        assert_eq!(slots.available_permits(), limits::PENDING_REQUESTS as usize);
    }

    #[test]
    fn critical_writes_slots_do_not_fragment_across_priority_classes() {
        let slots = WriteSlots::new();
        let mut decisions: Vec<_> = (0..5)
            .map(|_| slots.acquire("session.permission.reply").unwrap())
            .collect();
        let _intents: Vec<_> = (0..4)
            .map(|_| slots.acquire("session.switchModel").unwrap())
            .collect();
        drop(decisions.remove(0));
        let _ordinary: Vec<_> = (0..23)
            .map(|_| slots.acquire("session.rename").unwrap())
            .collect();
        assert!(
            slots.acquire("session.prompt").is_some(),
            "releasing a decision slot must not trap intent capacity behind ordinary writes"
        );
    }

    #[compio::test]
    async fn critical_writes_interaction_decisions_bypass_held_session_lane_while_request_does_not()
    {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        let driver = &mut harness.driver;
        let mut submit = |name: &'static str| {
            let dispatcher = &driver.shared.dispatcher;
            let operation = dispatcher.operation_id(name).unwrap();
            let (started, ran) = futures_channel::oneshot::channel();
            let (release, gate) = futures_channel::oneshot::channel();
            driver.lanes.submit(
                Some("ses_busy".into()),
                async move {
                    started.send(()).unwrap();
                    gate.await.unwrap();
                },
                Unsettled {
                    completions: driver.completions.for_operation(true, name).clone(),
                    cancelled: Arc::new(AtomicBool::new(false)),
                    request_id: name.into(),
                    descriptor: dispatcher.descriptor(operation).unwrap().clone(),
                },
            );
            (ran, release)
        };
        let (model, selected) = submit("session.switchModel");
        let (mut request, requested) = submit("session.interaction.request");
        let (resume, resumed) = submit("session.interaction.resume");
        let (stop, stopped) = submit("session.interaction.stop");
        ycoding_core::exec::timeout(Duration::from_secs(1), async {
            model.await.unwrap();
            resume.await.unwrap();
            assert_eq!(request.try_recv(), Ok(None));
            resumed.send(()).unwrap();
            stop.await.unwrap();
            assert_eq!(request.try_recv(), Ok(None));
            stopped.send(()).unwrap();
            selected.send(()).unwrap();
            request.await.unwrap();
            requested.send(()).unwrap();
        })
        .await
        .unwrap();
    }

    #[compio::test]
    async fn critical_writes_response_headroom_protects_decisions_without_starving_ordinary() {
        let budgets = Budgets {
            normal_window_bytes: 66 * 1024,
            normal_queue_bytes: 128 * 1024,
            ..Budgets::default()
        };
        let mut harness = Harness::new(budgets.clone(), budgets);
        let server_get = harness
            .driver
            .shared
            .dispatcher
            .operation_id("server.get")
            .unwrap();
        let perm_reply = harness
            .driver
            .shared
            .dispatcher
            .operation_id("session.permission.reply")
            .unwrap();
        let r0 = harness.send_request("server.get", machine_scope(), Vec::new());
        let r1 = harness.send_request("server.get", machine_scope(), Vec::new());
        let r2 = harness.send_request("server.get", machine_scope(), Vec::new());
        let r3 = harness.send_request("server.get", machine_scope(), Vec::new());
        let decision_request = v5::SessionPermissionReplyRequest {
            params: v5::SessionPermissionReplyRequestParams {
                session_id: convert::text("ses_busy"),
                request_id: convert::text("per_1"),
            },
            payload: v5::SessionPermissionReplyRequestPayload {
                reply: v5::PermissionReply::Once as i32,
                message: None,
            },
        }
        .encode_to_vec();
        let decision = harness.send_request(
            "session.permission.reply",
            session_scope("ses_busy"),
            decision_request,
        );
        for _ in 0..5 {
            let _ = harness.results.recv().await.unwrap();
        }
        harness.driver.complete(
            r0.clone(),
            Some(inline_server_get_result(&r0, server_get, 65_000)),
        );
        let frames0 = harness.driver.pump();
        assert_eq!(
            harness.deliver_server_get_results(&frames0, 65_000, false),
            std::slice::from_ref(&r0)
        );
        harness.driver.complete(
            r1.clone(),
            Some(inline_server_get_result(&r1, server_get, 65_000)),
        );
        harness.driver.complete(
            r2.clone(),
            Some(inline_server_get_result(&r2, server_get, 55_000)),
        );
        harness.driver.complete(
            r3.clone(),
            Some(inline_server_get_result(&r3, server_get, 10_000)),
        );
        let perm_descriptor = harness
            .driver
            .shared
            .dispatcher
            .descriptor(perm_reply)
            .unwrap();
        let decision_result = Settled::Result(v5::Result {
            request_id: decision.clone(),
            operation_id: perm_reply,
            settlement: v5::Settlement::Completed as i32,
            outcome: Some(v5::result::Outcome::Error(
                Failure::Invalid("x".repeat(2_000)).payload(perm_descriptor),
            )),
        });
        harness
            .driver
            .complete(decision.clone(), Some(decision_result));
        assert!(harness.driver.close.is_none());
        assert!(
            !harness
                .driver
                .pending_completions
                .iter()
                .any(|(id, _, _)| id == &decision),
            "decision response must fit into reserved normal-queue headroom instead of deferring behind ordinary backpressure"
        );
        assert!(
            harness
                .driver
                .pending_completions
                .iter()
                .any(|(id, _, _)| id == &r3),
            "ordinary response must defer without error when remaining normal queue space is reserved"
        );
    }

    #[compio::test]
    async fn critical_writes_keep_reserved_capacity_under_ordinary_pressure() {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        let driver = &mut harness.driver;
        let mut submit = |operation: &str, number: usize| {
            let request_id = number.to_string();
            driver.dispatch(v5::Request {
                request_id: request_id.clone(),
                operation_id: driver.shared.dispatcher.operation_id(operation).unwrap(),
                scope: session_scope("ses_busy"),
                payload: vec![],
            });
            driver.inflight.contains_key(&request_id)
        };
        for i in 0..24 {
            assert!(submit("session.rename", i));
        }
        assert!(
            !submit("session.rename", 24),
            "ordinary writes consumed reserved capacity"
        );
        for (i, operation) in [
            "session.switchModel",
            "session.switchAgent",
            "session.prompt",
            "session.command",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(submit(operation, 25 + i), "{operation}");
        }
        assert!(!submit("session.pending.steer", 29));
        for (i, operation) in [
            "session.permission.reply",
            "session.review.decide",
            "session.autonomy.set",
            "session.interrupt",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(submit(operation, 30 + i), "{operation}");
        }
        assert!(!submit("session.guardrail.request.reply", 34));
        assert_eq!(driver.inflight.len(), limits::PENDING_REQUESTS as usize);
    }

    #[compio::test]
    async fn critical_writes_settle_authorized_interactive_mutations_before_ordinary_pressure_releases()
     {
        use ycoding_core::tools::policy::questions;
        use ycoding_core::ycoding_schema::{parse_json, permission, question};

        let ordinary_entered = Arc::new(WaitQueue::new());
        let (ordinary_release, ordinary_released) = watch::channel(false);
        let intent_entered = Arc::new(WaitQueue::new());
        let (intent_release, intent_released) = watch::channel(false);

        let mut dispatcher = handlers::standard().unwrap();
        let ord_started = ordinary_entered.clone();
        dispatcher
            .replace("keepAwake.set", move |_, _: v5::KeepAwakeSetRequest| {
                let started = ord_started.clone();
                let mut released = ordinary_released.clone();
                async move {
                    started.wake();
                    let _ = released.wait_for(|value| *value).await;
                    Ok(v5::KeepAwakeSetResult {
                        data: v5::KeepAwakeStatus {
                            state: 3,
                            message: None,
                            ..Default::default()
                        },
                    })
                }
            })
            .unwrap();
        let int_started = intent_entered.clone();
        dispatcher
            .replace(
                "session.switchAgent",
                move |_, _: v5::SessionSwitchAgentRequest| {
                    let started = int_started.clone();
                    let mut released = intent_released.clone();
                    async move {
                        started.wake();
                        let _ = released.wait_for(|value| *value).await;
                        Ok(v5::SessionSwitchAgentResult { data: v5::Empty {} })
                    }
                },
            )
            .unwrap();

        let mut harness =
            Harness::new_with_dispatcher(Budgets::default(), Budgets::default(), dispatcher);
        let session_id = harness.seed_session("ses_local_cap").await;
        let _other_id = harness.seed_session("ses_local_other").await;

        type PermissionWait = ycoding_core::tools::policy::Wait<
            Result<(), ycoding_core::tools::policy::permissions::Error>,
        >;
        type QuestionWait = ycoding_core::tools::policy::Wait<
            Result<Vec<Vec<LosslessString>>, ycoding_core::tools::policy::questions::Error>,
        >;
        fn ask_pending_policies(
            core: &Core,
            session_id: &session::Id,
        ) -> (PermissionWait, PermissionWait, QuestionWait, QuestionWait) {
            let (_, location_services) = core.locations.session(session_id).unwrap();
            let permission_wait_1 = location_services
                .permissions
                .ask(
                    permission::Request::decode(
                        &parse_json(
                            r#"{"id":"per_local_cap_1","sessionID":"ses_local_cap","action":"read","resources":["a"]}"#,
                        )
                        .unwrap(),
                    )
                    .unwrap(),
                    Some("build".into()),
                )
                .unwrap()
                .wait
                .unwrap();
            let permission_wait_2 = location_services
                .permissions
                .ask(
                    permission::Request::decode(
                        &parse_json(
                            r#"{"id":"per_local_cap_2","sessionID":"ses_local_cap","action":"read","resources":["b"]}"#,
                        )
                        .unwrap(),
                    )
                    .unwrap(),
                    Some("build".into()),
                )
                .unwrap()
                .wait
                .unwrap();
            let questions::Admission::Pending(question_wait_1) = location_services
                .questions
                .ask(
                    question::Request::decode(
                        &parse_json(
                            r#"{"id":"que_local_cap_1","sessionID":"ses_local_cap","questions":[{"question":"Continue?","header":"Choose","options":[{"label":"One","description":"Continue"}]}]}"#,
                        )
                        .unwrap(),
                    )
                    .unwrap(),
                )
                .unwrap()
            else {
                panic!("expected pending question 1");
            };
            let questions::Admission::Pending(question_wait_2) = location_services
                .questions
                .ask(
                    question::Request::decode(
                        &parse_json(
                            r#"{"id":"que_local_cap_2","sessionID":"ses_local_cap","questions":[{"question":"Proceed?","header":"Choose","options":[{"label":"Yes","description":"Proceed"}]}]}"#,
                        )
                        .unwrap(),
                    )
                    .unwrap(),
                )
                .unwrap()
            else {
                panic!("expected pending question 2");
            };
            (
                permission_wait_1,
                permission_wait_2,
                question_wait_1,
                question_wait_2,
            )
        }
        let (permission_wait_1, permission_wait_2, question_wait_1, question_wait_2) =
            ask_pending_policies(harness.core(), &session_id);

        let keep_awake_payload = v5::KeepAwakeSetRequest {
            payload: v5::KeepAwakeSetRequestPayload { enabled: true },
        }
        .encode_to_vec();
        let ordinary = limits::PENDING_REQUESTS as usize - 8;
        let mut held_ordinary = Vec::with_capacity(ordinary);
        for _ in 0..ordinary {
            held_ordinary.push(harness.send_request(
                "keepAwake.set",
                machine_scope(),
                keep_awake_payload.clone(),
            ));
        }
        ycoding_core::exec::timeout(Duration::from_secs(2), ordinary_entered.wait())
            .await
            .unwrap()
            .unwrap();

        let settle_one = |harness: &mut Harness, expected_id: &str| {
            let frames = harness.driver.pump();
            for (ordinal, decisions) in harness.deliver_to_client(&frames) {
                for decision in decisions {
                    if let Decision::Settled {
                        request_id,
                        outcome,
                    } = decision
                    {
                        if let Some(ordinal) = ordinal {
                            let now = harness.driver.now();
                            harness
                                .client
                                .consume(v5::LedgerClass::Normal, ordinal, now)
                                .unwrap();
                        }
                        harness.flush_client_to_driver();
                        if request_id == expected_id {
                            return Some(outcome);
                        }
                    }
                }
            }
            None
        };

        let refused_keep_awake =
            harness.send_request("keepAwake.set", machine_scope(), keep_awake_payload.clone());
        assert!(matches!(
            settle_one(&mut harness, &refused_keep_awake),
            Some(Outcome::Rejected(error)) if error.type_name == v5::InvalidRequestError::full_name()
        ));

        let rename_payload = v5::SessionRenameRequest {
            params: v5::SessionRenameRequestParams {
                session_id: convert::text("ses_local_cap"),
            },
            payload: v5::SessionRenameRequestPayload {
                title: convert::text("Renamed After"),
            },
        }
        .encode_to_vec();
        let refused_rename = harness.send_request(
            "session.rename",
            session_scope("ses_local_cap"),
            rename_payload.clone(),
        );
        assert!(matches!(
            settle_one(&mut harness, &refused_rename),
            Some(Outcome::Rejected(error)) if error.type_name == v5::InvalidRequestError::full_name()
        ));

        let count_durable_events =
            |harness: &Harness, session_id: &str, event_type: &str| -> usize {
                use std::ops::Bound;
                use ycoding_core::ycoding_store::{
                    IndexOrder, IndexQuery, KeyPart, session::EventTable, tuple_key,
                };
                let session_key = LosslessString::from(session_id);
                let type_key = LosslessString::from(event_type);
                let prefix =
                    tuple_key(&[KeyPart::String(&session_key), KeyPart::String(&type_key)]);
                harness
                    ._store
                    .snapshot()
                    .unwrap()
                    .index_range::<EventTable>(
                        "event_aggregate_type_seq_idx",
                        IndexQuery {
                            lower: Bound::Unbounded,
                            upper: Bound::Unbounded,
                            prefix: Some(&prefix),
                            order: IndexOrder::Ascending,
                            after: None,
                            limit: 64,
                        },
                    )
                    .unwrap()
                    .len()
            };
        assert_eq!(
            count_durable_events(&harness, "ses_local_cap", "session.autonomy.updated.1"),
            0
        );

        let autonomy_payload = v5::SessionAutonomySetRequest {
            params: v5::SessionAutonomySetRequestParams {
                session_id: convert::text("ses_local_cap"),
            },
            payload: v5::SessionAutonomySet {
                kind: Some(v5::session_autonomy_set::Kind::Value2(
                    v5::SessionAutonomySetValue2 {
                        permissions: 3,
                        guardrails: None,
                        answers: None,
                    },
                )),
            },
        }
        .encode_to_vec();
        let autonomy_id = harness.send_request(
            "session.autonomy.set",
            session_scope("ses_local_cap"),
            autonomy_payload,
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, autonomy_id);
        harness.driver.complete(done, settled);
        match settle_one(&mut harness, &autonomy_id) {
            Some(Outcome::Success { payload, .. }) => {
                assert_eq!(payload.type_name, v5::SessionAutonomySetResult::full_name());
                let decoded: v5::SessionAutonomySetResult =
                    decode_strict(&payload.payload).unwrap();
                assert_eq!(decoded.data.revision, Some(1));
                assert_eq!(
                    (
                        decoded.data.permissions,
                        decoded.data.guardrails,
                        decoded.data.answers
                    ),
                    (3, 1, 1)
                );
            }
            other => panic!(
                "expected session.autonomy.set success under ordinary saturation, got {other:?}"
            ),
        }
        let autonomy_get_payload = v5::SessionAutonomyGetRequest {
            params: v5::SessionAutonomyGetRequestParams {
                session_id: convert::text("ses_local_cap"),
            },
        }
        .encode_to_vec();
        let autonomy_get_1 = harness.send_request(
            "session.autonomy.get",
            session_scope("ses_local_cap"),
            autonomy_get_payload.clone(),
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, autonomy_get_1);
        harness.driver.complete(done, settled);
        match settle_one(&mut harness, &autonomy_get_1) {
            Some(Outcome::Success { payload, .. }) => {
                assert_eq!(payload.type_name, v5::SessionAutonomyGetResult::full_name());
                let decoded: v5::SessionAutonomyGetResult =
                    decode_strict(&payload.payload).unwrap();
                assert_eq!(decoded.data.revision, Some(1));
                assert_eq!(
                    (
                        decoded.data.permissions,
                        decoded.data.guardrails,
                        decoded.data.answers
                    ),
                    (3, 1, 1)
                );
            }
            other => panic!(
                "expected session.autonomy.get readback under ordinary saturation, got {other:?}"
            ),
        }
        assert_eq!(
            count_durable_events(&harness, "ses_local_cap", "session.autonomy.updated.1"),
            1
        );

        let autonomy_successor_id = harness.send_request(
            "session.autonomy.set",
            session_scope("ses_local_cap"),
            v5::SessionAutonomySetRequest {
                params: v5::SessionAutonomySetRequestParams {
                    session_id: convert::text("ses_local_cap"),
                },
                payload: v5::SessionAutonomySet {
                    kind: Some(v5::session_autonomy_set::Kind::Value7(
                        v5::SessionAutonomySetValue7 {
                            permissions: None,
                            guardrails: 3,
                            answers: None,
                        },
                    )),
                },
            }
            .encode_to_vec(),
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, autonomy_successor_id);
        harness.driver.complete(done, settled);
        match settle_one(&mut harness, &autonomy_successor_id) {
            Some(Outcome::Success { payload, .. }) => {
                assert_eq!(payload.type_name, v5::SessionAutonomySetResult::full_name());
                let decoded: v5::SessionAutonomySetResult =
                    decode_strict(&payload.payload).unwrap();
                assert_eq!(decoded.data.revision, Some(2));
                assert_eq!(
                    (
                        decoded.data.permissions,
                        decoded.data.guardrails,
                        decoded.data.answers
                    ),
                    (3, 3, 1)
                );
            }
            other => panic!(
                "expected causal successor session.autonomy.set under ordinary saturation, got {other:?}"
            ),
        }
        let autonomy_get_2 = harness.send_request(
            "session.autonomy.get",
            session_scope("ses_local_cap"),
            autonomy_get_payload,
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, autonomy_get_2);
        harness.driver.complete(done, settled);
        match settle_one(&mut harness, &autonomy_get_2) {
            Some(Outcome::Success { payload, .. }) => {
                assert_eq!(payload.type_name, v5::SessionAutonomyGetResult::full_name());
                let decoded: v5::SessionAutonomyGetResult =
                    decode_strict(&payload.payload).unwrap();
                assert_eq!(decoded.data.revision, Some(2));
                assert_eq!(
                    (
                        decoded.data.permissions,
                        decoded.data.guardrails,
                        decoded.data.answers
                    ),
                    (3, 3, 1)
                );
            }
            other => panic!(
                "expected successor session.autonomy.get readback under ordinary saturation, got {other:?}"
            ),
        }
        assert_eq!(
            count_durable_events(&harness, "ses_local_cap", "session.autonomy.updated.1"),
            2
        );

        let perm_reply_1_payload = v5::SessionPermissionReplyRequest {
            params: v5::SessionPermissionReplyRequestParams {
                session_id: convert::text("ses_local_cap"),
                request_id: convert::text("per_local_cap_1"),
            },
            payload: v5::SessionPermissionReplyRequestPayload {
                reply: v5::PermissionReply::Once as i32,
                message: None,
            },
        }
        .encode_to_vec();
        let perm_reply_1 = harness.send_request(
            "session.permission.reply",
            session_scope("ses_local_cap"),
            perm_reply_1_payload.clone(),
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, perm_reply_1);
        harness.driver.complete(done, settled);
        assert!(matches!(
            settle_one(&mut harness, &perm_reply_1),
            Some(Outcome::Success { payload, .. })
                if payload.type_name == v5::SessionPermissionReplyResult::full_name()
        ));
        assert!(
            ycoding_core::exec::timeout(Duration::from_secs(2), permission_wait_1)
                .await
                .unwrap()
                .is_ok()
        );
        let duplicate_perm_reply_1 = harness.send_request(
            "session.permission.reply",
            session_scope("ses_local_cap"),
            perm_reply_1_payload,
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, duplicate_perm_reply_1);
        harness.driver.complete(done, settled);
        assert!(matches!(
            settle_one(&mut harness, &duplicate_perm_reply_1),
            Some(Outcome::Rejected(error))
                if error.type_name == v5::PermissionNotFoundError::full_name()
        ));

        let question_reply = harness.send_request(
            "session.question.reply",
            session_scope("ses_local_cap"),
            v5::SessionQuestionReplyRequest {
                params: v5::SessionQuestionReplyRequestParams {
                    session_id: convert::text("ses_local_cap"),
                    request_id: convert::text("que_local_cap_1"),
                },
                payload: v5::QuestionReply {
                    answers: v5::QuestionReplyAnswers {
                        items: vec![v5::QuestionAnswer {
                            items: vec![convert::text("One")],
                        }],
                    },
                },
            }
            .encode_to_vec(),
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, question_reply);
        harness.driver.complete(done, settled);
        assert!(matches!(
            settle_one(&mut harness, &question_reply),
            Some(Outcome::Success { payload, .. })
                if payload.type_name == v5::SessionQuestionReplyResult::full_name()
        ));
        let answers = ycoding_core::exec::timeout(Duration::from_secs(2), question_wait_1)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(answers, vec![vec![LosslessString::from("One")]]);

        let missing_interrupt = harness.send_request(
            "session.interrupt",
            session_scope("ses_missing"),
            v5::SessionInterruptRequest {
                params: v5::SessionInterruptRequestParams {
                    expected_execution_id: None,
                    signal_only: None,
                    session_id: convert::text("ses_missing"),
                },
            }
            .encode_to_vec(),
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, missing_interrupt);
        harness.driver.complete(done, settled);
        assert!(matches!(
            settle_one(&mut harness, &missing_interrupt),
            Some(Outcome::Rejected(error)) if error.type_name == v5::SessionNotFoundError::full_name()
        ));

        let switch_agent_payload = v5::SessionSwitchAgentRequest {
            params: v5::SessionSwitchAgentRequestParams {
                session_id: convert::text("ses_local_other"),
            },
            payload: v5::SessionSwitchAgentRequestPayload {
                agent: convert::text("build"),
            },
        }
        .encode_to_vec();
        let mut held_intent = Vec::with_capacity(4);
        for _ in 0..4 {
            held_intent.push(harness.send_request(
                "session.switchAgent",
                session_scope("ses_local_other"),
                switch_agent_payload.clone(),
            ));
        }
        ycoding_core::exec::timeout(Duration::from_secs(2), intent_entered.wait())
            .await
            .unwrap()
            .unwrap();

        let refused_intent = harness.send_request(
            "session.switchAgent",
            session_scope("ses_local_cap"),
            v5::SessionSwitchAgentRequest {
                params: v5::SessionSwitchAgentRequestParams {
                    session_id: convert::text("ses_local_cap"),
                },
                payload: v5::SessionSwitchAgentRequestPayload {
                    agent: convert::text("build"),
                },
            }
            .encode_to_vec(),
        );
        let switch_agent_errors = harness
            .driver
            .shared
            .dispatcher
            .operation_id("session.switchAgent")
            .and_then(|id| harness.driver.shared.dispatcher.descriptor(id))
            .unwrap()
            .error_types
            .clone();
        assert!(matches!(
            settle_one(&mut harness, &refused_intent),
            Some(Outcome::Rejected(error)) if switch_agent_errors.contains(&error.type_name)
        ));

        let decision_autonomy = harness.send_request(
            "session.autonomy.set",
            session_scope("ses_local_cap"),
            v5::SessionAutonomySetRequest {
                params: v5::SessionAutonomySetRequestParams {
                    session_id: convert::text("ses_local_cap"),
                },
                payload: v5::SessionAutonomySet {
                    kind: Some(v5::session_autonomy_set::Kind::Value8(
                        v5::SessionAutonomySetValue8 {
                            permissions: None,
                            guardrails: None,
                            answers: 3,
                        },
                    )),
                },
            }
            .encode_to_vec(),
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, decision_autonomy);
        harness.driver.complete(done, settled);
        assert!(matches!(
            settle_one(&mut harness, &decision_autonomy),
            Some(Outcome::Success { payload, .. })
                if payload.type_name == v5::SessionAutonomySetResult::full_name()
        ));
        assert_eq!(
            count_durable_events(&harness, "ses_local_cap", "session.autonomy.updated.1"),
            3
        );

        let perm_reply_2_payload = v5::SessionPermissionReplyRequest {
            params: v5::SessionPermissionReplyRequestParams {
                session_id: convert::text("ses_local_cap"),
                request_id: convert::text("per_local_cap_2"),
            },
            payload: v5::SessionPermissionReplyRequestPayload {
                reply: v5::PermissionReply::Once as i32,
                message: None,
            },
        }
        .encode_to_vec();
        let perm_reply_2 = harness.send_request(
            "session.permission.reply",
            session_scope("ses_local_cap"),
            perm_reply_2_payload.clone(),
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, perm_reply_2);
        harness.driver.complete(done, settled);
        assert!(matches!(
            settle_one(&mut harness, &perm_reply_2),
            Some(Outcome::Success { payload, .. })
                if payload.type_name == v5::SessionPermissionReplyResult::full_name()
        ));
        assert!(
            ycoding_core::exec::timeout(Duration::from_secs(2), permission_wait_2)
                .await
                .unwrap()
                .is_ok()
        );
        let duplicate_perm_reply_2 = harness.send_request(
            "session.permission.reply",
            session_scope("ses_local_cap"),
            perm_reply_2_payload,
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, duplicate_perm_reply_2);
        harness.driver.complete(done, settled);
        assert!(matches!(
            settle_one(&mut harness, &duplicate_perm_reply_2),
            Some(Outcome::Rejected(error))
                if error.type_name == v5::PermissionNotFoundError::full_name()
        ));

        let question_reject = harness.send_request(
            "session.question.reject",
            session_scope("ses_local_cap"),
            v5::SessionQuestionRejectRequest {
                params: v5::SessionQuestionRejectRequestParams {
                    session_id: convert::text("ses_local_cap"),
                    request_id: convert::text("que_local_cap_2"),
                },
            }
            .encode_to_vec(),
        );
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, question_reject);
        harness.driver.complete(done, settled);
        assert!(matches!(
            settle_one(&mut harness, &question_reject),
            Some(Outcome::Success { payload, .. })
                if payload.type_name == v5::SessionQuestionRejectResult::full_name()
        ));
        assert!(
            ycoding_core::exec::timeout(Duration::from_secs(2), question_wait_2)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );

        let _ = intent_release.send_replace(true);
        let _ = ordinary_release.send_replace(true);
        let mut remaining: BTreeSet<String> =
            held_intent.into_iter().chain(held_ordinary).collect();
        while !remaining.is_empty() {
            let (done, settled) =
                ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert!(remaining.remove(&done));
            harness.driver.complete(done.clone(), settled);
            assert!(matches!(
                settle_one(&mut harness, &done),
                Some(Outcome::Success { .. })
            ));
        }

        let rename_after = harness.send_request(
            "session.rename",
            session_scope("ses_local_cap"),
            rename_payload,
        );
        let mut client_now = harness.driver.now();
        while !harness.driver.inflight.contains_key(&rename_after)
            && harness.driver.pending_completions.is_empty()
        {
            client_now = harness
                .client
                .next_deadline()
                .expect("client deadline for queued rename")
                .max(client_now);
            while let Some(prepared) = harness.client.prepare_handoff(client_now) {
                let bytes = prepared.frame().encode_to_vec();
                harness
                    .client
                    .handoff(prepared, bytes.len() as u64, client_now)
                    .unwrap();
                harness.driver.receive(&bytes);
            }
        }
        let (done, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(done, rename_after);
        harness.driver.complete(done, settled);
        let frames = harness.driver.pump();
        let mut renamed = None;
        for bytes in &frames {
            let token = harness.client.admit_incoming(bytes.len() as u64).unwrap();
            let frame = decode_strict::<v5::Frame>(bytes).unwrap();
            let decisions = harness
                .client
                .accept_incoming(&token, frame, client_now)
                .unwrap();
            for decision in decisions {
                if let Decision::Settled {
                    request_id,
                    outcome,
                } = decision
                    && request_id == rename_after
                {
                    renamed = Some(outcome);
                }
            }
        }
        assert!(matches!(
            renamed,
            Some(Outcome::Success { payload, .. })
                if payload.type_name == v5::SessionRenameResult::full_name()
        ));
        assert_eq!(
            count_durable_events(&harness, "ses_local_cap", "session.autonomy.updated.1"),
            3
        );
        let autonomy_after = harness.core().autonomy.get(&session_id).unwrap();
        assert_eq!(
            (
                autonomy_after.permissions,
                autonomy_after.guardrails,
                autonomy_after.answers
            ),
            (
                ycoding_core::session::autonomy::DecisionMode::Auto,
                ycoding_core::session::autonomy::DecisionMode::Auto,
                ycoding_core::session::autonomy::DecisionMode::Auto,
            )
        );
        let session_after = harness
            .core()
            .sessions
            .get(&session_id)
            .unwrap()
            .expect("session must exist after pressure releases");
        assert_eq!(convert::readable(&session_after.title), "Renamed After");
    }

    #[compio::test]
    async fn critical_writes_form_replies_do_not_queue_behind_unrelated_machine_work() {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        let driver = &mut harness.driver;
        for (id, operation, target) in [
            (
                "machine",
                "keepAwake.set",
                v5::scope::Target::Machine(v5::Empty {}),
            ),
            (
                "form",
                "session.form.reply",
                v5::scope::Target::Form("ses_busy".into()),
            ),
            (
                "cancel",
                "session.form.cancel",
                v5::scope::Target::Form("ses_busy".into()),
            ),
        ] {
            driver.dispatch(v5::Request {
                request_id: id.into(),
                operation_id: driver.shared.dispatcher.operation_id(operation).unwrap(),
                scope: v5::Scope {
                    target: Some(target),
                },
                payload: Vec::new(),
            });
        }
        let lanes = driver.lanes.0.lock().unwrap();
        assert_eq!(lanes.len(), 2);
        let queued = lanes
            .values()
            .flatten()
            .map(|(_, pending)| pending.request_id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(queued, ["cancel"]);
    }

    #[compio::test]
    async fn critical_writes_controls_bypass_a_held_model_but_prompt_does_not() {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        let driver = &mut harness.driver;
        let mut submit = |name: &'static str| {
            let dispatcher = &driver.shared.dispatcher;
            let operation = dispatcher.operation_id(name).unwrap();
            let (started, ran) = futures_channel::oneshot::channel();
            let (release, gate) = futures_channel::oneshot::channel();
            driver.lanes.submit(
                Some("ses_busy".into()),
                async move {
                    started.send(()).unwrap();
                    gate.await.unwrap();
                },
                Unsettled {
                    completions: driver.completions.for_operation(true, name).clone(),
                    cancelled: Arc::new(AtomicBool::new(false)),
                    request_id: name.into(),
                    descriptor: dispatcher.descriptor(operation).unwrap().clone(),
                },
            );
            (ran, release)
        };
        let (model, selected) = submit("session.switchModel");
        let (mut prompt, sent) = submit("session.prompt");
        let (interrupt, interrupted) = submit("session.interrupt");
        let (remove, removed) = submit("session.remove");
        let (control, controlled) = submit("session.subagent.control");
        let (permission, replied) = submit("session.permission.reply");
        let (form_reply, form_replied) = submit("session.form.reply");
        let (form_cancel, form_cancelled) = submit("session.form.cancel");
        ycoding_core::exec::timeout(Duration::from_secs(2), async {
            model.await.unwrap();
            interrupt.await.unwrap();
            interrupted.send(()).unwrap();
            remove.await.unwrap();
            removed.send(()).unwrap();
            control.await.unwrap();
            assert_eq!(prompt.try_recv(), Ok(None));
            controlled.send(()).unwrap();
            permission.await.unwrap();
            assert_eq!(prompt.try_recv(), Ok(None));
            replied.send(()).unwrap();
            form_reply.await.unwrap();
            assert_eq!(prompt.try_recv(), Ok(None));
            form_replied.send(()).unwrap();
            form_cancel.await.unwrap();
            assert_eq!(prompt.try_recv(), Ok(None));
            form_cancelled.send(()).unwrap();
            selected.send(()).unwrap();
            prompt.await.unwrap();
            sent.send(()).unwrap();
        })
        .await
        .unwrap();
    }

    #[compio::test]
    async fn queued_write_cancel_returns_permits_without_releasing_the_lane() {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        let driver = &mut harness.driver;
        let operation_id = driver
            .shared
            .dispatcher
            .operation_id("session.rename")
            .unwrap();
        let unsettled = |id: &str| Unsettled {
            completions: driver
                .completions
                .for_operation(true, "session.rename")
                .clone(),
            cancelled: Arc::new(AtomicBool::new(false)),
            request_id: id.to_owned(),
            descriptor: driver
                .shared
                .dispatcher
                .descriptor(operation_id)
                .unwrap()
                .clone(),
        };
        let (release, gate) = futures_channel::oneshot::channel();
        let (sent, mut ran) = futures_channel::oneshot::channel();
        let lane = Some("ses_busy".to_owned());
        let last = unsettled("last");
        driver.lanes.submit(
            lane.clone(),
            async move { gate.await.unwrap() },
            unsettled("held"),
        );
        let capacity = driver.write_slots.available_permits();
        for i in 0..1000 {
            let request_id = i.to_string();
            driver.dispatch(v5::Request {
                request_id: request_id.clone(),
                operation_id,
                scope: session_scope("ses_busy"),
                payload: vec![],
            });
            assert_eq!(driver.write_slots.available_permits(), capacity - 1);
            driver.cancel(&v5::cancel::Target::RequestId(request_id), true);
            assert_eq!(driver.write_slots.available_permits(), capacity);
        }
        driver
            .lanes
            .submit(lane, async move { sent.send(()).unwrap() }, last);
        ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        assert_eq!(ran.try_recv(), Ok(None));
        release.send(()).unwrap();
        ycoding_core::exec::timeout(Duration::from_secs(2), ran)
            .await
            .unwrap()
            .unwrap();
    }

    #[compio::test]
    async fn availability_requests_log_settlement_and_connection_loss_without_identifiers() {
        let logs = Logs::default();
        let writer = logs.clone();
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish(),
        );
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        let epoch = harness.driver.epoch.clone();
        let session_get = v5::SessionGetRequest {
            params: v5::SessionGetRequestParams {
                session_id: crate::convert::text("ses_hidden"),
            },
        }
        .encode_to_vec();
        let settled = harness.send_request(
            "session.get",
            session_scope("ses_hidden"),
            session_get.clone(),
        );
        let (done, result) = harness.results.recv().await.unwrap();
        assert_eq!(done, settled);
        harness.driver.complete(done, result);
        let untraced = harness.send_request("server.get", machine_scope(), Vec::new());
        let (done, result) = harness.results.recv().await.unwrap();
        assert_eq!(done, untraced);
        harness.driver.complete(done, result);
        let abandoned =
            harness.send_request("session.get", session_scope("ses_hidden"), session_get);
        let (done, _) = harness.results.recv().await.unwrap();
        assert_eq!(done, abandoned);
        drop(harness);

        let output = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        let records = output
            .lines()
            .filter(|line| line.contains("v5 request settled"))
            .collect::<Vec<_>>();
        assert_eq!(records.len(), 2, "{output}");
        for (record, request, outcome) in [
            (records[0], &settled, "outcome=\"error\""),
            (records[1], &abandoned, "outcome=\"connection_closed\""),
        ] {
            assert!(record.contains(&format!("connection={epoch}")), "{record}");
            assert!(record.contains(&format!("request={request}")), "{record}");
            assert!(record.contains("operation=\"session.get\""), "{record}");
            assert!(record.contains("route=\"local\""), "{record}");
            assert!(record.contains(outcome), "{record}");
        }
        assert!(records[0].contains("error_type=\"ycoding.v5.SessionNotFoundError\""));
        assert!(!output.contains("ses_hidden"));
        assert!(!output.contains("server.get"));
    }

    #[compio::test]
    async fn transport_audit_cancel_before_result_handoff_releases_armed_event_interest() {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        harness.seed_session("ses_cancel_event").await;
        let baseline = harness.core().events.subscribers();
        for _ in 0..3 {
            let id = harness.send_request(
                "event.subscribe",
                global_scope(),
                v5::EventSubscribeRequest {
                    scope: session_scope("ses_cancel_event"),
                }
                .encode_to_vec(),
            );
            let (done, settled) = harness.results.recv().await.unwrap();
            assert_eq!(done, id);
            let sub = subscription_id_from_event_result(&settled);
            harness.driver.complete(done, settled);
            harness
                .client
                .cancel_request(&id, harness.driver.now())
                .unwrap();
            harness.flush_client_to_driver();
            let frames = harness.driver.pump();
            assert!(!frames.iter().any(|bytes| matches!(
                decode_strict::<v5::Frame>(bytes).unwrap().body,
                Some(v5::frame::Body::Result(result)) if result.request_id == id
            )));
            assert!(harness.driver.close.is_none());
            assert_eq!(harness.core().events.subscribers(), baseline);
            assert!(harness.driver.streams.is_empty());
            assert_eq!(
                harness
                    .driver
                    .shared
                    .environment
                    .subscriptions
                    .ended(&harness.driver.epoch, &sub),
                None
            );
        }
    }

    async fn complete_bulk(harness: &mut Harness, items: usize) -> String {
        let id = harness.send_request("server.get", machine_scope(), Vec::new());
        let (done, _) = harness.results.recv().await.unwrap();
        assert_eq!(done, id);
        let body = v5::ServerGetResult {
            urls: v5::ServerGetResultUrls {
                items: vec![convert::text(&"x".repeat(1024)); items],
            },
        }
        .encode_to_vec();
        assert!(body.len() as u64 > limits::INLINE_BODY_BYTES);
        let bulk = Bulk {
            request_id: id.clone(),
            operation_id: harness
                .driver
                .shared
                .dispatcher
                .operation_id("server.get")
                .unwrap(),
            type_name: v5::ServerGetResult::full_name(),
            body,
            content_kind: v5::ContentKind::TypedMessage,
        };
        harness.driver.complete(done, Some(Settled::Bulk(bulk)));
        id
    }

    #[compio::test]
    async fn transport_audit_local_cancel_after_end_enqueue_releases_transfer_owner() {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        for _ in 0..3 {
            let id = complete_bulk(&mut harness, 80).await;
            harness.driver.feed_transfers();
            assert!(harness.driver.connection.stats().queued_bytes[2] > 0);
            harness
                .client
                .cancel_request(&id, harness.driver.now())
                .unwrap();
            harness.flush_client_to_driver();
            assert_eq!(harness.driver.connection.stats().queued_bytes[2], 0);
            assert_eq!(harness.driver.connection.stats().pending_requests, 0);
            assert!(harness.driver.active_transfers.is_empty());
            assert!(harness.driver.transfers.is_empty());
            assert!(harness.driver.close.is_none());
        }
    }

    #[compio::test]
    async fn transport_audit_two_ready_local_transfers_share_the_first_bulk_window() {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        complete_bulk(&mut harness, 1024).await;
        complete_bulk(&mut harness, 80).await;
        let frames = harness.driver.pump();
        let mut starts = BTreeSet::new();
        let mut pieces = BTreeSet::new();
        for bytes in frames {
            match decode_strict::<v5::Frame>(&bytes).unwrap().body {
                Some(v5::frame::Body::BulkStart(start)) => {
                    starts.insert(start.transfer_id);
                }
                Some(v5::frame::Body::BulkPiece(piece)) => {
                    assert!(starts.contains(&piece.transfer_id));
                    pieces.insert(piece.transfer_id);
                }
                _ => {}
            }
        }
        assert!(harness.driver.close.is_none());
        assert_eq!(starts.len(), 2);
        assert_eq!(
            pieces, starts,
            "the earlier body monopolized the first window"
        );
    }

    #[compio::test]
    async fn unsubscribe_before_accept_cleans_up_event_stream_without_closing_1002() {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        harness.seed_session("ses_race_event").await;
        let baseline_subscribers = harness.core().events.subscribers();
        let request_id = harness.send_request(
            "event.subscribe",
            global_scope(),
            v5::EventSubscribeRequest {
                scope: session_scope("ses_race_event"),
            }
            .encode_to_vec(),
        );
        let (done_id, settled) = harness.results.recv().await.unwrap();
        assert_eq!(done_id, request_id);
        let sub_id = subscription_id_from_event_result(&settled);
        harness.driver.complete(done_id, settled);
        assert_eq!(harness.driver.streams.len(), 1);
        assert_eq!(
            harness.core().events.subscribers(),
            baseline_subscribers + 1
        );
        assert!(
            harness
                .driver
                .shared
                .environment
                .subscriptions
                .end(&harness.driver.epoch, &sub_id)
        );

        let frames = harness.driver.pump();
        assert!(
            harness.driver.close.is_none(),
            "connection closed unexpectedly: {:?}",
            harness.driver.close
        );
        assert!(harness.driver.streams.is_empty());
        assert_eq!(
            harness
                .driver
                .shared
                .environment
                .subscriptions
                .ended(&harness.driver.epoch, &sub_id),
            None
        );
        assert_eq!(harness.core().events.subscribers(), baseline_subscribers);
        for bytes in &frames {
            let frame = decode_strict::<v5::Frame>(bytes).unwrap();
            assert!(!matches!(frame.body, Some(v5::frame::Body::StreamEnd(_))));
        }
    }

    #[compio::test]
    async fn unsubscribe_before_accept_cleans_up_session_log_sub_without_closing_1002() {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        harness.seed_session("ses_race_log").await;
        let request_id = harness.send_request(
            "session.log",
            session_scope("ses_race_log"),
            v5::SessionLogRequest {
                params: v5::SessionLogRequestParams {
                    session_id: convert::text("ses_race_log"),
                },
                query: v5::SessionLogRequestQuery {
                    after: None,
                    follow: Some(true),
                },
            }
            .encode_to_vec(),
        );
        let (done_id, settled) = harness.results.recv().await.unwrap();
        assert_eq!(done_id, request_id);
        let sub_id = subscription_id_from_log_result(&settled);
        harness.driver.complete(done_id, settled);
        assert_eq!(harness.driver.subs.len(), 1);
        assert!(!harness.driver.subs[0].accepted);
        assert!(
            harness
                .driver
                .shared
                .environment
                .subscriptions
                .end(&harness.driver.epoch, &sub_id)
        );

        let frames = harness.driver.pump();
        assert!(
            harness.driver.close.is_none(),
            "connection closed unexpectedly: {:?}",
            harness.driver.close
        );
        assert!(harness.driver.subs.is_empty());
        assert!(harness.driver.follow.is_none());
        assert_eq!(
            harness
                .driver
                .shared
                .environment
                .subscriptions
                .ended(&harness.driver.epoch, &sub_id),
            None
        );
        for bytes in &frames {
            let frame = decode_strict::<v5::Frame>(bytes).unwrap();
            assert!(!matches!(frame.body, Some(v5::frame::Body::StreamEnd(_))));
        }
    }

    #[compio::test]
    async fn legacy_log_page_in_flight_does_not_block_an_independent_result() {
        let mut harness = Harness::new(Budgets::default(), Budgets::default());
        harness.seed_session("ses_slow_log").await;
        let log_request = harness.send_request(
            "session.log",
            session_scope("ses_slow_log"),
            v5::SessionLogRequest {
                params: v5::SessionLogRequestParams {
                    session_id: convert::text("ses_slow_log"),
                },
                query: v5::SessionLogRequestQuery {
                    after: None,
                    follow: Some(false),
                },
            }
            .encode_to_vec(),
        );
        let (id, settled) = harness.results.recv().await.unwrap();
        assert_eq!(id, log_request);
        let sub_id = subscription_id_from_log_result(&settled);
        harness.driver.complete(id, settled);
        let opening = harness.driver.pump();
        let LogPage::Loading(read) = std::mem::take(&mut harness.driver.subs[0].page) else {
            panic!("the log page must wait for its worker rather than running in the pump");
        };
        let (release, gate) = futures_channel::oneshot::channel();
        harness.driver.subs[0].page =
            LogPage::Loading(ycoding_core::exec::spawn_local(async move {
                gate.await.unwrap();
                read.await.unwrap()
            }));
        assert!(opening.iter().any(|bytes| matches!(
            decode_strict::<v5::Frame>(bytes).unwrap().body,
            Some(v5::frame::Body::Result(result)) if result.request_id == log_request
        )));

        let request = harness.send_request("health.get", machine_scope(), Vec::new());
        let (id, settled) =
            ycoding_core::exec::timeout(Duration::from_secs(2), harness.results.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(id, request);
        harness.driver.complete(id, settled);
        let frames = harness.driver.pump();
        assert!(frames.iter().any(|bytes| matches!(
            decode_strict::<v5::Frame>(bytes).unwrap().body,
            Some(v5::frame::Body::Result(result)) if result.request_id == request
                && matches!(result.outcome, Some(v5::result::Outcome::Success(_)))
        )));
        assert!(matches!(harness.driver.subs[0].page, LogPage::Loading(_)));

        release.send(()).unwrap();
        ycoding_core::exec::timeout(Duration::from_secs(2), harness.driver.stream_read_ready())
            .await
            .unwrap();
        assert!(harness.driver.pump().iter().any(|bytes| matches!(
            decode_strict::<v5::Frame>(bytes).unwrap().body,
            Some(v5::frame::Body::StreamEnd(end)) if end.subscription_id == sub_id
        )));
        assert!(harness.driver.close.is_none());
    }

    #[compio::test]
    async fn finite_session_log_retries_emit_synced_and_ends_after_limit_backpressure() {
        let budgets = Budgets {
            event_queue_count: 1,
            interactive_coalesce_ms: 0,
            ..Budgets::default()
        };
        let mut harness = Harness::new(budgets.clone(), budgets);
        harness.seed_session("ses_finite_sync").await;
        let request_id = harness.send_request(
            "session.log",
            session_scope("ses_finite_sync"),
            v5::SessionLogRequest {
                params: v5::SessionLogRequestParams {
                    session_id: convert::text("ses_finite_sync"),
                },
                query: v5::SessionLogRequestQuery {
                    after: None,
                    follow: Some(false),
                },
            }
            .encode_to_vec(),
        );
        let (done_id, settled) = harness.results.recv().await.unwrap();
        assert_eq!(done_id, request_id);
        let sub_id = subscription_id_from_log_result(&settled);
        harness.driver.complete(done_id, settled);

        let mut frames = harness.driver.pump();
        harness.driver.stream_read_ready().await;
        frames.extend(harness.driver.pump());
        assert!(
            harness.driver.close.is_none(),
            "connection closed unexpectedly: {:?}",
            harness.driver.close
        );
        assert!(
            harness.driver.subs.is_empty(),
            "finite session.log stalled after emit_synced hit Limit"
        );

        let mut synced_count = 0;
        let mut created_count = 0;
        let mut ended_sub = false;
        for bytes in &frames {
            let frame = decode_strict::<v5::Frame>(bytes).unwrap();
            match frame.body {
                Some(v5::frame::Body::EventBatch(batch)) if batch.subscription_id == sub_id => {
                    for record in batch.events {
                        let item =
                            v5::SessionLogItem::decode(record.event.payload.as_slice()).unwrap();
                        match item.kind {
                            Some(v5::session_log_item::Kind::Value1(_)) => created_count += 1,
                            Some(v5::session_log_item::Kind::Value52(_)) => synced_count += 1,
                            _ => {}
                        }
                    }
                }
                Some(v5::frame::Body::StreamEnd(end)) if end.subscription_id == sub_id => {
                    ended_sub = true;
                }
                _ => {}
            }
        }
        assert_eq!(created_count, 1);
        assert_eq!(synced_count, 1);
        assert!(ended_sub);
    }

    #[compio::test]
    async fn finite_session_log_retries_stream_end_after_limit_without_duplicate_synced() {
        let budgets = Budgets {
            interactive_coalesce_ms: 0,
            event_queue_bytes: 260,
            ..Budgets::default()
        };
        let mut harness = Harness::new(budgets.clone(), budgets);
        harness.seed_session("ses_finite_end").await;
        let request_id = harness.send_request(
            "session.log",
            session_scope("ses_finite_end"),
            v5::SessionLogRequest {
                params: v5::SessionLogRequestParams {
                    session_id: convert::text("ses_finite_end"),
                },
                query: v5::SessionLogRequestQuery {
                    after: Some(1),
                    follow: Some(false),
                },
            }
            .encode_to_vec(),
        );
        let (done_id, settled) = harness.results.recv().await.unwrap();
        assert_eq!(done_id, request_id);
        let sub_id = subscription_id_from_log_result(&settled);
        harness.driver.complete(done_id, settled);

        let mut frames = harness.driver.pump();
        harness.driver.stream_read_ready().await;
        frames.extend(harness.driver.pump());
        assert!(
            harness.driver.close.is_none(),
            "connection closed unexpectedly: {:?}",
            harness.driver.close
        );
        assert!(
            harness.driver.subs.is_empty(),
            "finite session.log stalled after StreamEnd hit Limit"
        );

        let mut synced_count = 0;
        let mut ended_sub = false;
        for bytes in &frames {
            let frame = decode_strict::<v5::Frame>(bytes).unwrap();
            match frame.body {
                Some(v5::frame::Body::EventBatch(batch)) if batch.subscription_id == sub_id => {
                    for record in batch.events {
                        let item =
                            v5::SessionLogItem::decode(record.event.payload.as_slice()).unwrap();
                        if matches!(item.kind, Some(v5::session_log_item::Kind::Value52(_))) {
                            synced_count += 1;
                        }
                    }
                }
                Some(v5::frame::Body::StreamEnd(end)) if end.subscription_id == sub_id => {
                    ended_sub = true;
                }
                _ => {}
            }
        }
        assert_eq!(synced_count, 1);
        assert!(ended_sub);
    }

    #[compio::test]
    async fn complete_applies_backpressure_on_normal_queue_bytes_instead_of_closing_1002() {
        let budgets = Budgets {
            normal_window_bytes: 128 * 1024,
            credit_bytes: 1,
            credit_delay_ms: 0,
            ..Budgets::default()
        };
        let mut harness = Harness::new(budgets.clone(), budgets);
        let op_id = harness
            .driver
            .shared
            .dispatcher
            .operation_id("server.get")
            .unwrap();

        let r1 = harness.send_request("server.get", machine_scope(), Vec::new());
        let r2 = harness.send_request("server.get", machine_scope(), Vec::new());
        let r3 = harness.send_request("server.get", machine_scope(), Vec::new());

        for _ in 0..3 {
            let _ = harness.results.recv().await.unwrap();
        }

        harness.driver.complete(
            r1.clone(),
            Some(inline_server_get_result(&r1, op_id, 65_500)),
        );
        let frames1 = harness.driver.pump();
        assert!(frames1.iter().any(|bytes| matches!(
            decode_strict::<v5::Frame>(bytes).unwrap().body,
            Some(v5::frame::Body::Result(_))
        )));
        assert!(harness.driver.close.is_none());

        harness.driver.complete(
            r2.clone(),
            Some(inline_server_get_result(&r2, op_id, 65_500)),
        );
        let frames2 = harness.driver.pump();
        assert!(!frames2.iter().any(|bytes| matches!(
            decode_strict::<v5::Frame>(bytes).unwrap().body,
            Some(v5::frame::Body::Result(_))
        )));
        assert!(harness.driver.close.is_none());

        harness.driver.complete(
            r3.clone(),
            Some(inline_server_get_result(&r3, op_id, 65_500)),
        );
        assert!(
            harness.driver.close.is_none(),
            "connection closed on NORMAL_QUEUE_BYTES backpressure: {:?}",
            harness.driver.close
        );
        assert_eq!(harness.driver.pending_completions.len(), 1);

        let mut settled_ids = harness.deliver_server_get_results(&frames1, 65_500, true);

        let frames3 = harness.driver.pump();
        assert!(harness.driver.close.is_none());
        assert_eq!(frames3.len(), 1);
        assert!(harness.driver.pending_completions.is_empty());
        settled_ids.extend(harness.deliver_server_get_results(&frames3, 65_500, true));

        let frames4 = harness.driver.pump();
        assert!(harness.driver.close.is_none());
        assert_eq!(frames4.len(), 1);
        settled_ids.extend(harness.deliver_server_get_results(&frames4, 65_500, false));
        assert_eq!(settled_ids, vec![r1, r2, r3]);
    }

    #[compio::test]
    async fn completion_backpressure_does_not_block_smaller_sibling() {
        let budgets = Budgets {
            normal_window_bytes: 128 * 1024,
            ..Budgets::default()
        };
        let mut harness = Harness::new(budgets.clone(), budgets);
        let op = harness
            .driver
            .shared
            .dispatcher
            .operation_id("server.get")
            .unwrap();
        let ids = (0..4)
            .map(|_| harness.send_request("server.get", machine_scope(), Vec::new()))
            .collect::<Vec<_>>();
        for _ in 0..4 {
            let _ = harness.results.recv().await.unwrap();
        }
        harness.driver.complete(
            ids[0].clone(),
            Some(inline_server_get_result(&ids[0], op, 65_500)),
        );
        let frames = harness.driver.pump();
        assert_eq!(
            harness.deliver_server_get_results(&frames, 65_500, false),
            [ids[0].clone()]
        );
        harness.driver.complete(
            ids[1].clone(),
            Some(inline_server_get_result(&ids[1], op, 65_500)),
        );
        let _ = harness.driver.pump();
        harness.driver.complete(
            ids[2].clone(),
            Some(inline_server_get_result(&ids[2], op, 65_500)),
        );
        harness.driver.complete(
            ids[3].clone(),
            Some(inline_server_get_result(&ids[3], op, 8)),
        );
        assert_eq!(harness.driver.pending_completions.len(), 1);
        assert_eq!(harness.driver.pending_completions[0].0, ids[2]);
        let frames = harness.driver.pump();
        assert_eq!(
            harness.deliver_server_get_results(&frames, 8, false),
            [ids[3].clone()]
        );
        assert!(harness.driver.close.is_none());
    }

    #[compio::test]
    async fn oversized_completion_returns_typed_error_and_allows_sibling() {
        let budgets = Budgets::default();
        let mut harness = Harness::new(budgets.clone(), budgets);
        let op = harness
            .driver
            .shared
            .dispatcher
            .operation_id("server.get")
            .unwrap();
        let first = harness.send_request("server.get", machine_scope(), Vec::new());
        let second = harness.send_request("server.get", machine_scope(), Vec::new());
        for _ in 0..2 {
            let _ = harness.results.recv().await.unwrap();
        }
        harness.driver.complete(
            first.clone(),
            Some(inline_server_get_result(&first, op, 70_000)),
        );
        harness.driver.complete(
            second.clone(),
            Some(inline_server_get_result(&second, op, 8)),
        );
        let frames = harness.driver.pump();
        let results = frames
            .iter()
            .filter_map(
                |bytes| match decode_strict::<v5::Frame>(bytes).unwrap().body {
                    Some(v5::frame::Body::Result(result)) => Some(result),
                    _ => None,
                },
            )
            .collect::<Vec<_>>();
        assert!(results.iter().any(|result| result.request_id == first
            && matches!(result.outcome, Some(v5::result::Outcome::Error(_)))));
        assert!(results.iter().any(|result| result.request_id == second
            && matches!(result.outcome, Some(v5::result::Outcome::Success(_)))));
        assert!(harness.driver.pending_completions.is_empty());
        assert!(harness.driver.close.is_none());
    }

    #[compio::test]
    async fn zero_control_capacity_preserves_control_results_without_dropping() {
        let budgets = Budgets::default();
        let mut harness = Harness::new(budgets.clone(), budgets);
        let op = harness
            .driver
            .shared
            .dispatcher
            .operation_id("server.get")
            .unwrap();
        let id = harness.send_request("server.get", machine_scope(), Vec::new());
        let _ = harness.results.recv().await.unwrap();
        harness
            .driver
            .complete(id.clone(), Some(inline_server_get_result(&id, op, 16)));
        let (frames, has_more) = harness.driver.pump_up_to(0, 32);
        assert!(frames.is_empty());
        assert!(!has_more);
        assert!(harness.driver.close.is_none());

        let (frames, has_more) = harness.driver.pump_up_to(32, 32);
        assert!(!has_more);
        assert_eq!(
            harness.deliver_server_get_results(&frames, 16, false),
            vec![id]
        );
    }

    #[test]
    fn a_runtime_told_to_stop_after_its_client_left_closes_the_connection_at_once() {
        crate::wire_trace::departed_peer::closes_within_five_seconds(|progress| async move {
            let logs = Logs::default();
            let writer = logs.clone();
            let _guard = tracing::subscriber::set_default(
                tracing_subscriber::fmt()
                    .with_ansi(false)
                    .with_writer(move || writer.clone())
                    .finish(),
            );
            let shared = test_shared(
                Services {
                    identity: Identity {
                        version: "test".into(),
                        pid: 1,
                        source_epoch: "source-test".into(),
                    },
                    auth: LocalAuth::disabled(),
                    cors: vec![],
                    budgets: Budgets::default(),
                    core: None,
                },
                handlers::standard().unwrap(),
            );
            let mut carriers = Vec::new();
            for _ in 0..20 {
                carriers.push(crate::wire_trace::departed_peer::carrier().await);
            }
            progress.send(()).unwrap();
            for carrier in carriers {
                let (stop, stopped) = watch::channel(false);
                let _ = stop.send_replace(true);
                super::run(carrier, shared.clone(), stopped).await;
            }
            let logged = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
            assert!(logged.contains("closing v5 connection"), "{logged}");
        });
    }
}
