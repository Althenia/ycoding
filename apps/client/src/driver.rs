use crate::{
    Domain, Error, Events, Scope, voice,
    wire::{self, Request, StreamPlan},
};
use compio::time::{sleep_until, timeout};
use futures_channel::oneshot;
use futures_util::{FutureExt, pin_mut, select_biased};
use maitake_sync::{Semaphore, WaitQueue, semaphore::OwnedPermit};
use prost::{Message as _, Name as _};
use see::sync as watch;
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeSet, HashMap, VecDeque},
    future::pending,
    rc::Rc,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_moq::{
    Carrier, Incoming, Mapping, PublishDoneCode, PublishDoneStatus, REQUEST_ERROR_DOES_NOT_EXIST,
    REQUEST_ERROR_INTERNAL_ERROR, REQUEST_ERROR_NOT_SUPPORTED, REQUEST_ERROR_UNAUTHORIZED,
    TrackEvent, TrackReceiver,
};
use ycoding_protocol::{
    OPERATIONS,
    connection::{
        Budgets, Close, Config, Connection, Decision, Direction, Outcome, ProtocolError,
        RequestPriority, RequestTurns, request_priority,
    },
    decode_strict, domain_json, limits, v5,
};

mod witness;

const NORMAL_CLOSE: u16 = 1000;
const CLOSE_REASON_CHARS: usize = 120;
const CONNECTION_EVENT_CAP: usize = limits::EVENT_QUEUE_BYTES as usize;
const INDEX_BUDGET_BYTES: usize = 512 * 1024;
const SESSION_BUDGET_BYTES: usize = 1024 * 1024;
const MIN_STREAM_BUDGET_BYTES: usize = 256 * 1024;
const DELTA_BUDGET_BYTES: usize = 256 * 1024;
const RETIRED_STREAM_CAP: usize = 256;
const MAX_FLUSH_BATCH: usize = 32;

const REQUESTS: usize = limits::PENDING_REQUESTS as usize;
const SESSION_SHARE: usize = REQUESTS / 4;
const LANE_CAPACITY: usize = REQUESTS - SESSION_SHARE;
const RESERVED: usize = SESSION_SHARE / 2;

struct Lane {
    slots: Arc<Semaphore>,
    share: usize,
    sessions: Mutex<HashMap<String, Weak<Semaphore>>>,
}

impl Lane {
    fn new(capacity: usize) -> Self {
        Self::with_share(capacity, (capacity / 4).max(1))
    }

    fn with_share(capacity: usize, share: usize) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(capacity)),
            share: share.max(1),
            sessions: Mutex::default(),
        }
    }

    async fn reserve(&self, request: &Request) -> Result<Reservation, Error> {
        let session = match &request.scope.target {
            Some(v5::scope::Target::Session(id) | v5::scope::Target::Form(id)) => {
                let slots = {
                    let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
                    sessions.retain(|_, slots| slots.strong_count() != 0);
                    let entry = sessions.entry(id.clone()).or_default();
                    entry.upgrade().unwrap_or_else(|| {
                        let slots = Arc::new(Semaphore::new(self.share));
                        *entry = Arc::downgrade(&slots);
                        slots
                    })
                };
                Some(slots.acquire_owned(1).await.map_err(|_| Error::Unsent)?)
            }
            _ => None,
        };
        Ok(Reservation {
            _lane: self
                .slots
                .acquire_owned(1)
                .await
                .map_err(|_| Error::Unsent)?,
            selection: None,
            _session: session,
        })
    }
}

struct Reservation {
    selection: Option<Arc<AtomicBool>>,
    _lane: OwnedPermit,
    _session: Option<OwnedPermit>,
}

const RETIREMENT_ERROR: Error = Error::Transport(crate::UNCONFIRMED_RETIREMENT);

#[derive(Default)]
struct Selections {
    model: Weak<AtomicBool>,
    agent: Weak<AtomicBool>,
}

impl Selections {
    fn active(&self) -> bool {
        self.model.strong_count() != 0 || self.agent.strong_count() != 0
    }
}

#[derive(Clone)]
pub(crate) struct Owner(Arc<OwnerInner>);

struct OwnerInner {
    reads: Arc<Lane>,
    writes: Arc<Lane>,
    intents: Arc<Lane>,
    decisions: Arc<Lane>,
    selections: Mutex<HashMap<String, Selections>>,
    waits: Arc<Lane>,
    read_commands: async_channel::Sender<DriverCommand>,
    priority_commands: async_channel::Sender<DriverCommand>,
    write_commands: async_channel::Sender<DriverCommand>,
    wake: Arc<WaitQueue>,
    stop: Arc<Stop>,
    retired: watch::Receiver<bool>,
    tracks: bool,
    next_log: AtomicU64,
}

#[derive(Default)]
struct Stop {
    requested: Mutex<bool>,
    reason: Mutex<String>,
    notify: WaitQueue,
    same_contract: AtomicBool,
}

impl Stop {
    fn lock(&self) -> MutexGuard<'_, bool> {
        self.requested
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    async fn wait(&self) {
        let _ = self.notify.wait_for(|| *self.lock()).await;
    }
}

struct WakeOnDrop<'a>(&'a WaitQueue);

impl Drop for WakeOnDrop<'_> {
    fn drop(&mut self) {
        self.0.wake();
    }
}

impl Owner {
    pub(crate) fn wake(&self) -> Arc<WaitQueue> {
        self.0.wake.clone()
    }

    pub(crate) fn has_matching_contract(&self) -> bool {
        self.0.stop.same_contract.load(Ordering::Acquire)
    }

    pub(crate) fn supports_tracks(&self) -> bool {
        self.0.tracks
    }

    pub(crate) fn next_log_id(&self) -> String {
        format!("log-{}", self.0.next_log.fetch_add(1, Ordering::Relaxed))
    }

    pub(crate) fn stopping(&self) -> bool {
        *self.0.stop.lock()
    }

    pub(crate) async fn shutdown(&self) -> Result<(), Error> {
        self.close("").await
    }

    pub(crate) async fn close(&self, reason: &str) -> Result<(), Error> {
        {
            let mut requested = self.0.stop.lock();
            if !*requested {
                *self
                    .0
                    .stop
                    .reason
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) =
                    reason.chars().take(CLOSE_REASON_CHARS).collect();
            }
            *requested = true;
        }
        self.0.stop.notify.wake_all();
        let mut retired = self.0.retired.clone();
        loop {
            if *retired.borrow_and_update() {
                return Ok(());
            }
            if retired.changed().await.is_err() {
                return if *retired.borrow() {
                    Ok(())
                } else {
                    Err(RETIREMENT_ERROR)
                };
            }
        }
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
        let _wake = WakeOnDrop(&self.0.wake);
        let sent = Arc::new(AtomicBool::new(false));
        let name = request.operation.diagnostic_name.as_str();
        let mut selection = None;
        let mut dependencies = [None, None];
        let (commands, lane) = if name == "session.wait" {
            (&self.0.read_commands, &self.0.waits)
        } else if request.operation.mutation == v5::MutationClass::Read as i32 {
            (&self.0.read_commands, &self.0.reads)
        } else {
            match request_priority(name) {
                RequestPriority::Decision => (&self.0.priority_commands, &self.0.decisions),
                RequestPriority::Intent => {
                    if let Some(v5::scope::Target::Session(id)) = &request.scope.target {
                        let mut selections = self
                            .0
                            .selections
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        selections.retain(|_, state| state.active());
                        match name {
                            "session.switchModel" | "session.switchAgent" => {
                                let state = Arc::new(AtomicBool::new(false));
                                let pending = selections.entry(id.clone()).or_default();
                                if name == "session.switchModel" {
                                    pending.model = Arc::downgrade(&state);
                                } else {
                                    pending.agent = Arc::downgrade(&state);
                                }
                                selection = Some(state);
                            }
                            "session.prompt" | "session.command" | "session.turn.start"
                            | "session.turn.steer" => {
                                if let Some(pending) = selections.get(id) {
                                    dependencies =
                                        [pending.model.upgrade(), pending.agent.upgrade()];
                                }
                            }
                            _ => {}
                        }
                    }
                    (&self.0.priority_commands, &self.0.intents)
                }
                RequestPriority::Ordinary => (&self.0.write_commands, &self.0.writes),
            }
        };
        let mut reservation = {
            let reserve = lane.reserve(&request).fuse();
            let closed = commands.closed().fuse();
            pin_mut!(reserve, closed);
            select_biased! {
                _ = closed => return Err(Error::Unsent),
                result = reserve => result?,
            }
        };
        reservation.selection = selection;
        if self.stopping()
            || dependencies
                .iter()
                .flatten()
                .any(|selected| !selected.load(Ordering::Acquire))
        {
            return Err(Error::Unsent);
        }
        commands
            .send(DriverCommand::Request(Command {
                reservation: Some(reservation),
                request,
                reply,
                sent: sent.clone(),
            }))
            .await
            .map_err(|_| Error::Unsent)?;
        answer
            .await
            .unwrap_or_else(|_| Err(send_disposition(&sent)))
    }

    pub(crate) fn open_voice(&self, open: voice::Open) -> Result<(), Error> {
        if self.stopping() {
            return Err(Error::Unsent);
        }
        self.0
            .read_commands
            .try_send(DriverCommand::Voice(open))
            .map_err(|_| Error::Unsent)
    }

    pub(crate) async fn open_track(
        &self,
        track: String,
    ) -> Result<ycoding_moq::TrackReceiver, Error> {
        if self.stopping() {
            return Err(Error::Unsent);
        }
        let _wake = WakeOnDrop(&self.0.wake);
        let (reply, answer) = oneshot::channel();
        self.0
            .read_commands
            .send(DriverCommand::Track { track, reply })
            .await
            .map_err(|_| Error::Unsent)?;
        answer.await.unwrap_or(Err(Error::Unsent))
    }

    pub(crate) async fn subscribe_track(
        &self,
        track: String,
        kind: TrackKind,
    ) -> Result<TrackSubscription, Error> {
        if self.stopping() {
            return Err(Error::Unsent);
        }
        let _wake = WakeOnDrop(&self.0.wake);
        let (reply, answer) = oneshot::channel();
        self.0
            .read_commands
            .send(DriverCommand::SubscribeTrack { track, kind, reply })
            .await
            .map_err(|_| Error::Unsent)?;
        let mut subscription = answer.await.unwrap_or(Err(Error::Unsent))?;
        if (&mut subscription.accepted).await.is_ok() {
            return Ok(subscription);
        }
        Err(match (&mut subscription.terminal).await {
            Ok(Err(error)) => error,
            Ok(Ok(())) | Err(_) => Error::StreamInterrupted,
        })
    }
}

pub(crate) enum TrackKind {
    Index,
    Session(String),
    Log(StreamPlan),
}

pub(crate) struct TrackSubscription {
    pub(crate) receive: async_channel::Receiver<Batch>,
    pub(crate) deltas: Option<async_channel::Receiver<Batch>>,
    pub(crate) terminal: oneshot::Receiver<Result<(), Error>>,
    accepted: oneshot::Receiver<()>,
}

enum DriverCommand {
    Request(Command),
    Voice(voice::Open),
    Track {
        track: String,
        reply: oneshot::Sender<Result<ycoding_moq::TrackReceiver, Error>>,
    },
    SubscribeTrack {
        track: String,
        kind: TrackKind,
        reply: oneshot::Sender<Result<TrackSubscription, Error>>,
    },
}

struct Command {
    reservation: Option<Reservation>,
    request: Request,
    reply: Reply,
    sent: Arc<AtomicBool>,
}

pub(crate) enum Reply {
    Call(oneshot::Sender<Result<Domain, Error>>),
    Stream {
        ready: oneshot::Sender<Result<Option<Domain>, Error>>,
        end: oneshot::Sender<Result<(), Error>>,
        batches: async_channel::Sender<Batch>,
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
            Self::Call(reply) => reply.is_canceled(),
            Self::Stream { ready, .. } => ready.is_canceled() && !sent.load(Ordering::Acquire),
            Self::Cleanup => false,
        }
    }
}

fn list_read(operation_id: u32) -> bool {
    OPERATIONS.iter().any(|operation| {
        operation.operation_id == operation_id
            && operation.diagnostic_name == "session.team.shell.list"
    })
}

struct Pending {
    read: bool,
    priority: RequestPriority,
    _reservation: Option<Reservation>,
    sent: Arc<AtomicBool>,
    plan: Option<StreamPlan>,
    reply: Reply,
}

pub(crate) struct Batch {
    pub(crate) events: Events,
    _budget: OwnedPermit,
}

struct Delivery {
    end: oneshot::Sender<Result<(), Error>>,
    batches: async_channel::Sender<Batch>,
}

struct BudgetPool {
    state: Mutex<BudgetPoolState>,
}

#[derive(Default)]
struct BudgetPoolState {
    allocated_bytes: usize,
    slices: HashMap<u64, SliceEntry>,
    next_id: u64,
}

struct SliceEntry {
    semaphore: Arc<Semaphore>,
    bytes: usize,
}

struct BudgetSlice {
    id: u64,
    semaphore: Arc<Semaphore>,
    pool: Arc<BudgetPool>,
}

impl BudgetPool {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(BudgetPoolState::default()),
        })
    }

    fn allocate(self: &Arc<Self>, desired: usize) -> Option<BudgetSlice> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut available = CONNECTION_EVENT_CAP.saturating_sub(state.allocated_bytes);
        if available < MIN_STREAM_BUDGET_BYTES {
            let mut needed = MIN_STREAM_BUDGET_BYTES - available;
            let reclaimable: usize = state
                .slices
                .values()
                .map(|entry| {
                    let excess = entry.bytes.saturating_sub(MIN_STREAM_BUDGET_BYTES);
                    excess.min(entry.semaphore.available_permits())
                })
                .sum();
            if reclaimable < needed {
                return None;
            }
            let mut reclaimed = 0usize;
            for entry in state.slices.values_mut() {
                if needed == 0 {
                    break;
                }
                let excess = entry.bytes.saturating_sub(MIN_STREAM_BUDGET_BYTES);
                if excess == 0 {
                    continue;
                }
                let free = entry.semaphore.available_permits();
                let take = excess.min(free).min(needed);
                if take > 0
                    && let Ok(permit) = entry.semaphore.try_acquire(take)
                {
                    permit.forget();
                    entry.bytes -= take;
                    reclaimed += take;
                    needed -= take;
                }
            }
            state.allocated_bytes -= reclaimed;
            available += reclaimed;
        }
        if available < MIN_STREAM_BUDGET_BYTES {
            return None;
        }
        let grant = available.min(desired.max(MIN_STREAM_BUDGET_BYTES));
        let id = state.next_id;
        state.next_id = state.next_id.wrapping_add(1);
        let semaphore = Arc::new(Semaphore::new(grant));
        state.allocated_bytes += grant;
        state.slices.insert(
            id,
            SliceEntry {
                semaphore: semaphore.clone(),
                bytes: grant,
            },
        );
        Some(BudgetSlice {
            id,
            semaphore,
            pool: self.clone(),
        })
    }
}

impl BudgetSlice {
    fn try_acquire(&self, frame_bytes: usize) -> Option<OwnedPermit> {
        let bytes = frame_bytes.max(1);
        if let Ok(permit) = self.semaphore.try_acquire_owned(bytes) {
            return Some(permit);
        }
        if bytes > limits::SERVER_FRAME_BYTES as usize {
            return None;
        }
        let state = self
            .pool
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let slice_bytes = state.slices.get(&self.id)?.bytes;
        if bytes > slice_bytes && slice_bytes > 0 {
            self.semaphore.try_acquire_owned(slice_bytes).ok()
        } else {
            None
        }
    }
}

impl Drop for BudgetSlice {
    fn drop(&mut self) {
        let mut state = self
            .pool
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = state.slices.remove(&self.id) {
            state.allocated_bytes = state.allocated_bytes.saturating_sub(entry.bytes);
        }
    }
}

struct Stream {
    plan: StreamPlan,
    scope: v5::Scope,
    delivery: Option<Delivery>,
    budget: Option<BudgetSlice>,
    synced: bool,
    cleanup_at: Option<u64>,
}

struct TrackEntry {
    identity: Rc<OnceCell<Option<String>>>,
    track_id: String,
    cancel: oneshot::Sender<Error>,
    receipt: Rc<Cell<(u64, u64)>>,
}

struct Driver {
    connection: Rc<RefCell<Connection>>,
    tracks_enabled: bool,
    source_epoch: Arc<str>,
    connection_epoch: Option<String>,
    ready: Option<oneshot::Sender<Result<(), Error>>>,
    start: Instant,
    pending: HashMap<String, Pending>,
    read_backlog: VecDeque<Command>,
    write_backlog: VecDeque<Command>,
    read_streak: u8,
    turns: RequestTurns,
    wake: Arc<WaitQueue>,
    streams: HashMap<String, Stream>,
    retired_streams: VecDeque<String>,
    tracks: HashMap<u64, TrackEntry>,
    next_track: u64,
    budgets: Arc<BudgetPool>,
    fragment_budget: Arc<Semaphore>,
    close: Option<Close>,
    stop: Arc<Stop>,
    witness: Option<witness::Witness>,
}

struct DriverCommands {
    read: async_channel::Receiver<DriverCommand>,
    priority: async_channel::Receiver<DriverCommand>,
    write: async_channel::Receiver<DriverCommand>,
}

pub(crate) async fn open(carrier: Carrier, source_epoch: Arc<str>) -> Result<Owner, Error> {
    let tracks = carrier.mapping() == Mapping::Tracks;
    let (ready, established) = oneshot::channel();
    let (read_commands, read_receive) = async_channel::bounded(limits::PENDING_REQUESTS as usize);
    let (priority_commands, priority_receive) =
        async_channel::bounded(limits::PENDING_REQUESTS as usize);
    let (write_commands, write_receive) = async_channel::bounded(limits::PENDING_REQUESTS as usize);
    let wake = Arc::new(WaitQueue::new());
    let stop = Arc::new(Stop::default());
    let (retire, retired) = watch::channel(false);
    let owner = Owner(Arc::new(OwnerInner {
        reads: Arc::new(Lane::new(LANE_CAPACITY - SESSION_SHARE)),
        writes: Arc::new(Lane::new(REQUESTS)),
        intents: Arc::new(Lane::with_share(SESSION_SHARE, 1)),
        decisions: Arc::new(Lane::with_share(SESSION_SHARE, 2)),
        selections: Mutex::default(),
        waits: Arc::new(Lane::new(SESSION_SHARE)),
        read_commands,
        priority_commands,
        write_commands,
        wake: wake.clone(),
        stop: stop.clone(),
        retired,
        tracks,
        next_log: AtomicU64::new(1),
    }));
    if compio::runtime::Runtime::try_current().is_none() {
        return Err(Error::Transport("no compio runtime"));
    }
    let driver = compio::runtime::spawn(async move {
        run(
            carrier,
            source_epoch,
            DriverCommands {
                read: read_receive,
                priority: priority_receive,
                write: write_receive,
            },
            wake,
            ready,
            stop,
        )
        .await;
        let _ = retire.send_replace(true);
    });
    if let Err(error) = established.await.map_err(|_| RETIREMENT_ERROR)? {
        driver.await.map_err(|_| RETIREMENT_ERROR)?;
        return Err(error);
    }
    driver.detach();
    Ok(owner)
}

async fn run(
    mut carrier: Carrier,
    source_epoch: Arc<str>,
    commands: DriverCommands,
    wake: Arc<WaitQueue>,
    ready: oneshot::Sender<Result<(), Error>>,
    stop: Arc<Stop>,
) {
    let tracks_enabled = carrier.mapping() == Mapping::Tracks;
    let mut event_types: BTreeSet<String> = OPERATIONS
        .iter()
        .filter(|operation| {
            operation
                .roles
                .contains(&(v5::PeerRole::LocalClient as i32))
        })
        .flat_map(|operation| operation.event_types.iter().cloned())
        .collect();
    event_types.insert(v5::IndexNotice::full_name());
    let config = Config {
        local_role: v5::PeerRole::LocalClient,
        peer_role: v5::PeerRole::Server,
        source_epoch: String::new(),
        connection_epoch: String::new(),
        budgets: Budgets {
            ping_interval_ms: 300,
            ..Budgets::default()
        },
        authorized_sessions: BTreeSet::new(),
        authorized_workspaces: BTreeSet::new(),
        reservation: None,
        event_types,
        tracks: tracks_enabled,
    };
    let mut connection = match Connection::new(config, OPERATIONS.clone(), 0) {
        Ok(connection) => connection,
        Err(error) => {
            let _ = ready.send(Err(Error::Protocol(error)));
            return;
        }
    };
    connection.set_pong_timeout_ms(ycoding_protocol::connection::PONG_TIMEOUT_MS);
    let mut driver = Driver {
        connection: Rc::new(RefCell::new(connection)),
        tracks_enabled,
        source_epoch,
        connection_epoch: None,
        ready: Some(ready),
        start: Instant::now(),
        pending: HashMap::new(),
        read_backlog: VecDeque::new(),
        write_backlog: VecDeque::new(),
        read_streak: 0,
        turns: RequestTurns::default(),
        wake: wake.clone(),
        streams: HashMap::new(),
        retired_streams: VecDeque::new(),
        tracks: HashMap::new(),
        next_track: 0,
        budgets: BudgetPool::new(),
        fragment_budget: Arc::new(Semaphore::new(limits::BULK_MESSAGE_BYTES as usize)),
        close: None,
        stop: stop.clone(),
        witness: witness::from_environment(),
    };
    let result = {
        let stop_wait = stop.wait().fuse();
        let drive = driver.drive(&mut carrier, &commands, &wake, &stop).fuse();
        pin_mut!(stop_wait, drive);
        select_biased! {
            _ = stop_wait => Ok(()),
            result = drive => result,
        }
    };
    for commands in [&commands.priority, &commands.read, &commands.write] {
        commands.close();
        while let Ok(command) = commands.try_recv() {
            match command {
                DriverCommand::Request(command) => command.reply.reject(Error::Unsent),
                DriverCommand::Voice(open) => open.reject(Error::Unsent),
                DriverCommand::Track { reply, .. } => {
                    let _ = reply.send(Err(Error::Unsent));
                }
                DriverCommand::SubscribeTrack { reply, .. } => {
                    let _ = reply.send(Err(Error::Unsent));
                }
            }
        }
    }
    if let Some(witness) = &driver.witness {
        witness.closed();
    }
    let failed = result.is_err();
    let close = driver.finish(result.err());
    let (code, reason) = match close {
        Some(close) if failed => (close.code, close.reason().into_owned()),
        _ if *stop.lock() => (
            NORMAL_CLOSE,
            stop.reason
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        ),
        Some(close) => (close.code, close.reason().into_owned()),
        None => return,
    };
    let _ = timeout(Duration::from_secs(1), carrier.close(code, &reason)).await;
}

impl Driver {
    async fn drive(
        &mut self,
        carrier: &mut Carrier,
        commands: &DriverCommands,
        wake: &WaitQueue,
        stop: &Stop,
    ) -> Result<(), Error> {
        self.connection
            .borrow_mut()
            .start(0)
            .map_err(Error::Protocol)?;
        let mut voice = voice::Tracks::new(carrier);
        enum Event {
            Command(Result<DriverCommand, async_channel::RecvError>),
            Incoming(Incoming),
            Wake,
            Timer,
        }
        'drive: loop {
            let queued = self
                .connection
                .borrow()
                .pong_overdue(self.now())
                .then(|| carrier.try_recv())
                .flatten();
            let event = 'event: {
                if let Some(incoming) = queued {
                    break 'event Event::Incoming(incoming);
                }
                let has_more = loop {
                    for commands in [&commands.priority, &commands.write, &commands.read] {
                        for command in
                            std::iter::from_fn(|| commands.try_recv().ok()).take(REQUESTS)
                        {
                            match command {
                                DriverCommand::Request(command) => self.admit(command),
                                DriverCommand::Voice(open) => voice.open(carrier, open),
                                DriverCommand::Track { track, reply } => {
                                    let _ = reply.send(open_track(carrier, track));
                                }
                                DriverCommand::SubscribeTrack { track, kind, reply } => {
                                    self.subscribe_track(carrier, track, kind, reply);
                                }
                            }
                        }
                    }
                    let deferred_cleanup = self.cancel_abandoned()?;
                    let _ = self.drain_backlog();
                    let (flushed_any, has_more) = self.flush(carrier, stop)?;
                    if *stop.lock() {
                        return Ok(());
                    }
                    if has_more {
                        break true;
                    }
                    if !(deferred_cleanup && flushed_any) && !self.drain_backlog() {
                        break false;
                    }
                };
                if self.connection_epoch.is_some()
                    && let Some(ready) = self.ready.take()
                {
                    let _ = ready.send(Ok(()));
                }
                let timer = self
                    .connection
                    .borrow()
                    .next_deadline()
                    .into_iter()
                    .chain(
                        self.streams
                            .values()
                            .filter_map(|stream| stream.cleanup_at)
                            .map(|at| at.saturating_add(limits::DELIVERY_TIMEOUT_MS)),
                    )
                    .min();
                let wait_event = async {
                    let read_command = commands.read.recv().fuse();
                    let priority_command = commands.priority.recv().fuse();
                    let write_command = commands.write.recv().fuse();
                    let resumed = carrier.send_resumed().fuse();
                    let incoming = carrier.recv().fuse();
                    let woken = wake.wait().fuse();
                    let deadline = async {
                        if let Some(at) = timer {
                            sleep_until(self.start + Duration::from_millis(at)).await;
                        } else {
                            pending::<()>().await;
                        }
                    }
                    .fuse();
                    pin_mut!(
                        read_command,
                        priority_command,
                        write_command,
                        incoming,
                        woken,
                        deadline,
                        resumed
                    );
                    futures_util::select! {
                        command = priority_command => Event::Command(command),
                        command = read_command => Event::Command(command),
                        _ = voice.progress().fuse() => Event::Wake,
                        incoming = incoming => Event::Incoming(incoming),
                        command = write_command => Event::Command(command),
                        _ = woken => Event::Wake,
                        _ = resumed => Event::Wake,
                        _ = deadline => Event::Timer,
                    }
                };
                if has_more {
                    match futures_util::future::select(
                        std::pin::pin!(wait_event),
                        std::pin::pin!(yield_now()),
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
                Event::Command(Ok(DriverCommand::Request(command))) => self.admit(command),
                Event::Command(Ok(DriverCommand::Voice(open))) => voice.open(carrier, open),
                Event::Command(Ok(DriverCommand::Track { track, reply })) => {
                    let _ = reply.send(open_track(carrier, track));
                }
                Event::Command(Ok(DriverCommand::SubscribeTrack { track, kind, reply })) => {
                    self.subscribe_track(carrier, track, kind, reply);
                }
                Event::Command(Err(_)) => return Ok(()),
                Event::Incoming(incoming) => {
                    let mut next = Some(incoming);
                    let mut processed = 0usize;
                    while let Some(incoming) = next {
                        match incoming {
                            Incoming::Frame(bytes) => {
                                self.receive(&bytes)?;
                                processed += 1;
                                next = (processed < 16).then(|| carrier.try_recv()).flatten();
                            }
                            Incoming::Oversized(length) => {
                                let _ = self.connection.borrow_mut().admit_incoming(length);
                                return Err(Error::Protocol(ProtocolError::Limit));
                            }
                            Incoming::Failed => {
                                return Err(Error::Protocol(ProtocolError::Malformed));
                            }
                            Incoming::Closed {
                                code: Some(4401 | 4403),
                                ..
                            } if self.ready.is_some() => {
                                return Err(Error::Authentication);
                            }
                            Incoming::Closed { code, reason } => {
                                return Err(Error::Transport(closed_reason(code, &reason)));
                            }
                        }
                    }
                }
                Event::Wake | Event::Timer => {}
            }
        }
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn enqueue(&mut self, request: &Request) -> Result<String, ProtocolError> {
        let epoch = self
            .connection_epoch
            .as_deref()
            .ok_or(ProtocolError::Epoch)?;
        let reserved = request.reserve(epoch);
        let headroom = match request_priority(&request.operation.diagnostic_name) {
            RequestPriority::Decision => 0,
            RequestPriority::Intent => RESERVED,
            RequestPriority::Ordinary => SESSION_SHARE,
        } as u64
            * 1024;
        if !self
            .connection
            .borrow()
            .has_normal_headroom(reserved, headroom)
        {
            return Err(ProtocolError::Limit);
        }
        let now = self.now();
        self.connection.borrow_mut().request(
            request.operation.operation_id,
            request.scope.clone(),
            request.payload.clone(),
            reserved,
            now,
        )
    }

    fn admit(&mut self, command: Command) {
        if command.reply.abandoned(&command.sent) {
            return;
        }
        if command.request.operation.mutation == v5::MutationClass::Read as i32 {
            self.read_backlog.push_back(command);
        } else {
            self.write_backlog.push_back(command);
        }
    }

    fn drain_backlog(&mut self) -> bool {
        let mut admitted = false;
        #[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
        enum WriteLane {
            Normal(Option<String>),
            Decision(String),
            Interrupt(Option<String>),
            Remove(Option<String>),
        }
        let mut blocked: BTreeSet<WriteLane> = BTreeSet::new();
        let mut reads = self.read_backlog.len();
        let mut ordinary = self
            .pending
            .values()
            .filter(|p| p.priority == RequestPriority::Ordinary)
            .count();
        let mut writes = self
            .pending
            .values()
            .filter(|p| !p.read && p.priority == RequestPriority::Ordinary)
            .count();
        let mut non_decisions = self
            .pending
            .values()
            .filter(|p| p.priority != RequestPriority::Decision)
            .count();
        fn write_lane(request: &Request) -> WriteLane {
            let lane =
                ycoding_protocol::connection::mutation_lane(&request.scope).map(str::to_owned);
            match request.operation.diagnostic_name.as_str() {
                "session.interrupt" | "session.turn.interrupt" => WriteLane::Interrupt(lane),
                "session.remove" => WriteLane::Remove(lane),
                name if lane.is_some()
                    && ycoding_protocol::connection::independent_session_decision(name) =>
                {
                    WriteLane::Decision(lane.unwrap())
                }
                _ => WriteLane::Normal(lane),
            }
        }
        loop {
            let mut lanes = BTreeSet::new();
            let mut next = None;
            for (index, command) in self.write_backlog.iter().enumerate() {
                let lane = write_lane(&command.request);
                if blocked.contains(&lane) || !lanes.insert(lane) {
                    continue;
                }
                let priority = request_priority(&command.request.operation.diagnostic_name);
                if priority == RequestPriority::Ordinary
                    && (ordinary > LANE_CAPACITY || (ordinary == LANE_CAPACITY && writes != 0))
                {
                    continue;
                }
                if priority != RequestPriority::Decision && non_decisions >= REQUESTS - RESERVED {
                    continue;
                }
                if next.is_none_or(|(_, best)| self.turns.rank(priority) > self.turns.rank(best)) {
                    next = Some((index, priority));
                }
            }
            let read = reads > 0
                && (ordinary < LANE_CAPACITY || (ordinary == LANE_CAPACITY && writes == ordinary))
                && non_decisions < REQUESTS - RESERVED
                && next.is_none_or(|(_, priority)| {
                    if priority == RequestPriority::Ordinary {
                        self.read_streak < 4
                    } else {
                        self.turns.rank(RequestPriority::Ordinary) > self.turns.rank(priority)
                    }
                });
            let (mut command, priority, index) = if read {
                reads -= 1;
                (
                    self.read_backlog.pop_front().unwrap(),
                    RequestPriority::Ordinary,
                    0,
                )
            } else if let Some((index, priority)) = next {
                (self.write_backlog.remove(index).unwrap(), priority, index)
            } else {
                break;
            };
            if command.reply.abandoned(&command.sent) {
                continue;
            }
            match self.enqueue(&command.request) {
                Ok(id) => {
                    self.turns.record(priority);
                    if priority != RequestPriority::Decision {
                        non_decisions += 1;
                    }
                    if priority == RequestPriority::Ordinary {
                        ordinary += 1;
                        if read {
                            self.read_streak = self.read_streak.saturating_add(1);
                        } else {
                            self.read_streak = 0;
                            writes += 1;
                        }
                    }
                    self.pending.insert(
                        id,
                        Pending {
                            read,
                            priority,
                            _reservation: command.reservation,
                            sent: command.sent,
                            plan: command.request.stream.take(),
                            reply: command.reply,
                        },
                    );
                    admitted = true;
                }
                Err(ProtocolError::Limit)
                    if self.connection_epoch.as_deref().is_some_and(|epoch| {
                        self.connection.borrow().can_fit_normal(
                            command.request.payload.len(),
                            command.request.reserve(epoch),
                        )
                    }) =>
                {
                    if read {
                        self.read_backlog.push_back(command);
                    } else {
                        let lane = write_lane(&command.request);
                        blocked.insert(lane);
                        self.write_backlog.insert(index, command);
                    }
                }
                Err(error) => command.reply.reject(Error::RequestRejected(error)),
            }
        }
        admitted
    }

    fn subscribe_track(
        &mut self,
        carrier: &Carrier,
        track: String,
        kind: TrackKind,
        reply: oneshot::Sender<Result<TrackSubscription, Error>>,
    ) {
        if reply.is_canceled() {
            return;
        }
        let Some(connection_epoch) = self.connection_epoch.clone() else {
            let _ = reply.send(Err(Error::Protocol(ProtocolError::Epoch)));
            return;
        };
        let desired = match kind {
            TrackKind::Index => INDEX_BUDGET_BYTES,
            TrackKind::Session(_) | TrackKind::Log(_) => SESSION_BUDGET_BYTES,
        };
        let Some(budget) = self.budgets.allocate(desired) else {
            let _ = reply.send(Err(Error::RequestRejected(ProtocolError::Limit)));
            return;
        };
        let mut receiver = match carrier.subscribe_receipted_track(track.clone()) {
            Ok(receiver) => receiver,
            Err(ycoding_moq::Error::Closed(_)) => {
                let _ = reply.send(Err(Error::Unsent));
                return;
            }
            Err(ycoding_moq::Error::Timeout) => {
                let _ = reply.send(Err(Error::Transport("MoQ track subscribe timed out")));
                return;
            }
            Err(ycoding_moq::Error::Protocol) => {
                let _ = reply.send(Err(Error::Protocol(ProtocolError::Malformed)));
                return;
            }
            Err(_) => {
                let _ = reply.send(Err(Error::Transport("MoQ track subscribe failed")));
                return;
            }
        };
        let (durable_tx, receive) = async_channel::bounded(limits::EVENT_BATCH_COUNT as usize);
        let (delta_tx, deltas) = match kind {
            TrackKind::Session(_) => {
                let (tx, rx) = async_channel::bounded(limits::EVENT_BATCH_COUNT as usize);
                (Some(tx), Some(rx))
            }
            TrackKind::Index | TrackKind::Log(_) => (None, None),
        };
        let (end, terminal) = oneshot::channel();
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let Some(accepted) = receiver.take_accepted() else {
            let _ = reply.send(Err(Error::Transport("MoQ track subscribe failed")));
            return;
        };
        let subscription = TrackSubscription {
            receive,
            deltas,
            terminal,
            accepted,
        };
        if reply.send(Ok(subscription)).is_err() {
            receiver.unsubscribe();
            return;
        }
        let track_key = self.next_track;
        self.next_track = self.next_track.wrapping_add(1);
        let receipt = Rc::new(Cell::new((0, 0)));
        let identity = Rc::new(OnceCell::new());
        self.tracks.insert(
            track_key,
            TrackEntry {
                identity: identity.clone(),
                receipt: receipt.clone(),
                track_id: track,
                cancel: cancel_tx,
            },
        );
        compio::runtime::spawn(run_track(TrackTask {
            connection: self.connection.clone(),
            identity,
            receipt,
            wake: self.wake.clone(),
            receiver,
            kind,
            durable_tx,
            delta_tx,
            end,
            cancel: cancel_rx,
            durable_budget: budget,
            fragment_budget: self.fragment_budget.clone(),
            source_epoch: self.source_epoch.clone(),
            connection_epoch,
        }))
        .detach();
    }

    fn cancel_abandoned(&mut self) -> Result<bool, Error> {
        let now = self.now();
        let mut deferred = false;
        let mut retired = Vec::new();
        self.tracks.retain(|_, entry| {
            if entry.cancel.is_canceled() {
                if let Some(identity) = entry.identity.get() {
                    retired.push(identity.as_ref().unwrap_or(&entry.track_id).clone());
                }
                return false;
            }
            true
        });
        for name in retired {
            self.connection
                .borrow_mut()
                .retire_dynamic_events(&name)
                .map_err(Error::Protocol)?;
        }
        for entry in self.tracks.values() {
            let (through, bytes) = entry.receipt.take();
            let identity = entry.identity.get().and_then(Option::as_deref);
            if bytes != 0
                && (identity.is_some()
                    || !self.tracks.values().any(|other| {
                        other.track_id == entry.track_id && !std::ptr::eq(other, entry)
                    }))
            {
                self.connection
                    .borrow_mut()
                    .consume_dynamic_events(
                        identity.unwrap_or(&entry.track_id),
                        through,
                        bytes,
                        now,
                    )
                    .map_err(Error::Protocol)?;
            }
        }
        self.read_backlog
            .retain(|command| !command.reply.abandoned(&command.sent));
        self.write_backlog
            .retain(|command| !command.reply.abandoned(&command.sent));
        let abandoned = self
            .pending
            .iter()
            .filter(|(_, work)| work.reply.abandoned(&work.sent))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in abandoned {
            let now = self.now();
            let cancelled = self.connection.borrow_mut().cancel_request(&id, now);
            let decisions = match cancelled {
                Ok(decisions) => decisions,
                Err(ProtocolError::Limit) if !self.connection.borrow().is_closed() => {
                    deferred = true;
                    break;
                }
                Err(error) => return Err(Error::Protocol(error)),
            };
            self.apply(decisions, 0)?;
        }
        let now = self.now();
        let expired = self
            .streams
            .iter()
            .filter_map(|(id, stream)| {
                stream
                    .cleanup_at
                    .filter(|at| now.saturating_sub(*at) >= limits::DELIVERY_TIMEOUT_MS)
                    .map(|_| id.clone())
            })
            .collect::<Vec<_>>();
        for id in expired {
            self.streams.remove(&id);
            if !self.retired_streams.iter().any(|retired| retired == &id) {
                if self.retired_streams.len() >= RETIRED_STREAM_CAP {
                    self.retired_streams.pop_front();
                }
                self.retired_streams.push_back(id);
            }
        }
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
                    stream.budget = None;
                }
                if stream.delivery.is_none() && stream.cleanup_at.is_none() {
                    Some((id.clone(), matches!(stream.plan, StreamPlan::Index)))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        for (id, is_index) in cleanup {
            if self.pending.len() >= LANE_CAPACITY {
                deferred = true;
                break;
            }
            let request = if is_index {
                Request::new(
                    "index.unsubscribe",
                    Scope::Machine,
                    wire::object([("subscription_id", wire::text(&id))]),
                    false,
                )?
            } else {
                Request::new(
                    "event.unsubscribe",
                    Scope::Global,
                    wire::object([("subscription_id", wire::text(&id))]),
                    false,
                )?
            };
            match self.enqueue(&request) {
                Ok(request_id) => {
                    self.pending.insert(
                        request_id,
                        Pending {
                            read: false,
                            priority: RequestPriority::Ordinary,
                            _reservation: None,
                            sent: Arc::new(AtomicBool::new(false)),
                            plan: None,
                            reply: Reply::Cleanup,
                        },
                    );
                    if let Some(stream) = self.streams.get_mut(&id) {
                        stream.cleanup_at = Some(now);
                    }
                }
                Err(ProtocolError::Limit) => {
                    deferred = true;
                    break;
                }
                Err(error) => return Err(Error::Protocol(error)),
            }
        }
        Ok(deferred)
    }

    fn flush(&mut self, carrier: &Carrier, stop: &Stop) -> Result<(bool, bool), Error> {
        let mut pumped = 0usize;
        let mut flushed_any = false;
        while pumped < MAX_FLUSH_BATCH {
            let now = self.now();
            if carrier.send_capacity() == 0 {
                let decisions = self.connection.borrow_mut().advance(now);
                self.apply(decisions, 0)?;
                return Ok((flushed_any, false));
            }
            let prepared = self.connection.borrow_mut().prepare_handoff(now);
            let notifications = self.connection.borrow_mut().take_decisions();
            self.apply(notifications, 0)?;
            let Some(prepared) = prepared else {
                return Ok((flushed_any, false));
            };
            if let Some(v5::frame::Body::Request(request)) = &prepared.frame().body
                && self
                    .pending
                    .get(&request.request_id)
                    .is_some_and(|work| work.reply.abandoned(&work.sent))
            {
                self.connection
                    .borrow_mut()
                    .abort_prepared(prepared)
                    .map_err(Error::Protocol)?;
                let _ = self.cancel_abandoned()?;
                continue;
            }
            let bytes = prepared.frame().encode_to_vec();
            let now = self.now();
            let stopped = stop.lock();
            if *stopped {
                return Ok((flushed_any, false));
            }
            let decisions = self
                .connection
                .borrow_mut()
                .handoff(prepared, bytes.len() as u64, now)
                .map_err(Error::Protocol)?;
            for decision in decisions {
                if let Decision::Send(frame) = decision {
                    if !carrier.send(bytes) {
                        return Err(Error::Transport("MoQ send"));
                    }
                    if let Some(v5::frame::Body::Request(request)) = &frame.body {
                        if let Some(witness) = &self.witness {
                            witness.sent(&request.request_id, list_read(request.operation_id));
                        }
                        if let Some(work) = self.pending.get(&request.request_id) {
                            work.sent.store(true, Ordering::Release);
                        }
                    }
                    flushed_any = true;
                    pumped += 1;
                    break;
                }
                self.apply(vec![decision], 0)?;
            }
        }
        Ok((flushed_any, true))
    }

    fn receive(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let Some(token) = self
            .connection
            .borrow_mut()
            .admit_incoming(bytes.len() as u64)
        else {
            return Err(Error::Protocol(ProtocolError::Limit));
        };
        let Ok(frame) = decode_strict::<v5::Frame>(bytes) else {
            let decisions = self
                .connection
                .borrow_mut()
                .reject_incoming(&token)
                .map_err(Error::Protocol)?;
            return self.apply(decisions, 0);
        };
        let ready_epoch = if let Some(v5::frame::Body::Ready(ready)) = &frame.body {
            if ready.source_epoch != self.source_epoch.as_ref() {
                return Err(Error::IdentityMismatch);
            }
            Some((
                ready.connection_epoch.clone(),
                ready
                    .contract_digest
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
                    == ycoding_protocol::CONTRACT_DIGEST,
            ))
        } else {
            None
        };
        let ordinal = frame.delivery_ordinal;
        let event_track_id = if self.tracks_enabled {
            match &frame.body {
                Some(v5::frame::Body::EventBatch(batch)) => self
                    .streams
                    .get(&batch.subscription_id)
                    .map(|stream| stream.plan.track_id(&batch.subscription_id)),
                _ => None,
            }
        } else {
            None
        };
        let normal = frame.ledger == Some(v5::LedgerClass::Normal as i32)
            && matches!(
                &frame.body,
                Some(v5::frame::Body::Result(_) | v5::frame::Body::Control(_)),
            );
        let now = self.now();
        let decisions = self
            .connection
            .borrow_mut()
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
        let track_stalled = event_track_id.as_deref().is_some_and(|track_id| {
            decisions.iter().any(|decision| {
                matches!(decision, Decision::TrackStalled { track_id: stalled } if stalled == track_id)
            })
        });
        if decisions
            .iter()
            .any(|decision| matches!(decision, Decision::Established))
        {
            let (epoch, same_contract) =
                ready_epoch.ok_or(Error::Protocol(ProtocolError::Epoch))?;
            self.connection_epoch = Some(epoch);
            if let Some(witness) = &self.witness {
                witness.opened();
            }
            self.stop
                .same_contract
                .store(same_contract, Ordering::Release);
        }
        self.apply(decisions, bytes.len())?;
        if let Some(class) = receipt {
            let now = self.now();
            let ordinal = ordinal.ok_or(Error::Protocol(ProtocolError::Malformed))?;
            if class == v5::LedgerClass::Event
                && let Some(track_id) = event_track_id
            {
                if !track_stalled {
                    let more = self
                        .connection
                        .borrow_mut()
                        .consume_track(&track_id, class, ordinal, now)
                        .map_err(Error::Protocol)?;
                    self.apply(more, 0)?;
                }
            } else {
                self.connection
                    .borrow_mut()
                    .consume(class, ordinal, now)
                    .map_err(Error::Protocol)?;
            }
        }
        Ok(())
    }

    fn apply(&mut self, decisions: Vec<Decision>, frame_bytes: usize) -> Result<(), Error> {
        for decision in decisions {
            match decision {
                Decision::Established
                | Decision::Control(_)
                | Decision::AssetMetadata { .. }
                | Decision::EventBatchReleased { .. } => {}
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
                        crate::SOURCE_CHANGED
                    };
                    for id in ids {
                        self.invalidate(&id, Error::ResyncRequired(reason))?;
                    }
                }
                Decision::StreamComplete(id) => {
                    if let Some(pos) = self.retired_streams.iter().position(|r| r == &id) {
                        self.retired_streams.remove(pos);
                    }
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
                Decision::TrackStalled { track_id } => {
                    let now = self.now();
                    let reset = self.connection.borrow_mut().reset_track(&track_id, now);
                    self.invalidate_track(&track_id)?;
                    for decision in reset {
                        if let Decision::Closed(close) = decision {
                            let error = close.category;
                            self.close = Some(close);
                            return Err(Error::Protocol(error));
                        }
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

    fn invalidate_track(&mut self, track_id: &str) -> Result<(), Error> {
        let matching_tracks = self
            .tracks
            .iter()
            .filter(|(_, entry)| match entry.identity.get() {
                Some(Some(id)) => id == track_id,
                Some(None) => entry.track_id == track_id,
                None => false,
            })
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        for key in matching_tracks {
            if let Some(entry) = self.tracks.remove(&key) {
                let _ = entry.cancel.send(Error::ResyncRequired("track stalled"));
            }
        }
        let matching_streams = self
            .streams
            .iter()
            .filter(|(id, stream)| stream.plan.track_id(id) == track_id)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in matching_streams {
            self.invalidate(&id, Error::ResyncRequired("track stalled"))?;
        }
        Ok(())
    }

    fn settle(&mut self, id: &str, outcome: Outcome) -> Result<(), Error> {
        let Some(Pending {
            plan,
            reply,
            sent,
            _reservation,
            ..
        }) = self.pending.remove(id)
        else {
            return Ok(());
        };
        let result = match outcome {
            Outcome::Unsent => Err(Error::Unsent),
            Outcome::Unknown => Err(send_disposition(&sent)),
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
                    .borrow_mut()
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
                    .borrow_mut()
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
        if let Some(selected) = _reservation
            .as_ref()
            .and_then(|slot| slot.selection.as_ref())
        {
            selected.store(result.is_ok(), Ordering::Release);
        }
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
                if let Err(error) = self.connection.borrow_mut().accept_subscription(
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
                let desired = if plan.is_index_or_global() {
                    INDEX_BUDGET_BYTES
                } else {
                    SESSION_BUDGET_BYTES
                };
                let Some(budget) = self.budgets.allocate(desired) else {
                    let _ = ready.send(Err(Error::RequestRejected(ProtocolError::Limit)));
                    self.streams.insert(
                        sub_id,
                        Stream {
                            plan,
                            scope,
                            delivery: None,
                            budget: None,
                            synced: false,
                            cleanup_at: None,
                        },
                    );
                    return Ok(());
                };
                let delivery = ready
                    .send(Ok(connected))
                    .ok()
                    .map(|_| Delivery { end, batches });
                let budget = delivery.as_ref().map(|_| budget);
                self.streams.insert(
                    sub_id,
                    Stream {
                        plan,
                        scope,
                        delivery,
                        budget,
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
            if self.retired_streams.iter().any(|retired| retired == &id) {
                return Ok(());
            }
            return Err(Error::Protocol(ProtocolError::Unknown));
        };
        let (Some(delivery), Some(budget_slice)) = (&stream.delivery, &stream.budget) else {
            return Ok(());
        };
        let Some(budget) = budget_slice.try_acquire(frame_bytes) else {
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
            Ok(()) | Err(async_channel::TrySendError::Closed(_)) => Ok(()),
            Err(async_channel::TrySendError::Full(_)) => {
                self.invalidate(&id, Error::ResyncRequired("event buffer is full"))
            }
        }
    }

    fn invalidate(&mut self, id: &str, error: Error) -> Result<(), Error> {
        if let Some(stream) = self.streams.get_mut(id) {
            stream.budget = None;
            if let Some(delivery) = stream.delivery.take() {
                let _ = delivery.end.send(Err(error));
            }
        }
        let now = self.now();
        self.connection
            .borrow_mut()
            .begin_hydration(id)
            .map_err(Error::Protocol)?;
        self.connection
            .borrow_mut()
            .complete_hydration(id, self.source_epoch.to_string(), now)
            .map_err(Error::Protocol)?;
        Ok(())
    }

    fn finish(&mut self, error: Option<Error>) -> Option<Close> {
        let notifications = self.connection.borrow_mut().take_decisions();
        let _ = self.apply(notifications, 0);
        let decisions = match error.as_ref() {
            Some(Error::Protocol(category)) => self.connection.borrow_mut().close(*category),
            Some(Error::IdentityMismatch) => {
                self.connection.borrow_mut().close(ProtocolError::Epoch)
            }
            _ => self.connection.borrow_mut().disconnect(false),
        };
        let _ = self.apply(decisions, 0);
        if let Some(ready) = self.ready.take() {
            let fallback = match &self.close {
                Some(close) => Error::Transport(closed_reason(Some(close.code), &close.reason())),
                None => Error::Transport("MoQ session closed before Ready"),
            };
            let _ = ready.send(Err(error.unwrap_or(fallback)));
        }
        for command in self
            .read_backlog
            .drain(..)
            .chain(self.write_backlog.drain(..))
        {
            command.reply.reject(send_disposition(&command.sent));
        }
        for (_, work) in self.pending.drain() {
            work.reply.reject(send_disposition(&work.sent));
        }
        for (_, stream) in self.streams.drain() {
            if let Some(delivery) = stream.delivery {
                let _ = delivery.end.send(Err(Error::StreamInterrupted));
            }
        }
        for (_, entry) in self.tracks.drain() {
            let _ = entry.cancel.send(Error::StreamInterrupted);
        }
        self.close.take()
    }
}

struct TrackTask {
    connection: Rc<RefCell<Connection>>,
    identity: Rc<OnceCell<Option<String>>>,
    receipt: Rc<Cell<(u64, u64)>>,
    wake: Arc<WaitQueue>,
    receiver: TrackReceiver,
    kind: TrackKind,
    durable_tx: async_channel::Sender<Batch>,
    delta_tx: Option<async_channel::Sender<Batch>>,
    end: oneshot::Sender<Result<(), Error>>,
    cancel: oneshot::Receiver<Error>,
    durable_budget: BudgetSlice,
    fragment_budget: Arc<Semaphore>,
    source_epoch: Arc<str>,
    connection_epoch: String,
}

const MALFORMED_FRAGMENT: Error = Error::ResyncRequired("invalid event fragment");

struct PartialEvent {
    batch: v5::EventBatch,
    id: String,
    created_ms: i64,
    bytes: Vec<u8>,
    total: usize,
    permit: OwnedPermit,
}

fn assemble_event_batch(
    fragment: &mut Option<PartialEvent>,
    mut batch: v5::EventBatch,
    budget: &Arc<Semaphore>,
) -> Result<Option<(v5::EventBatch, Option<OwnedPermit>)>, Error> {
    let fragment_type = v5::TrackEventFragment::full_name();
    if !batch
        .events
        .iter()
        .any(|record| record.event.type_name == fragment_type)
    {
        return if fragment.is_some() {
            Err(MALFORMED_FRAGMENT)
        } else {
            Ok(Some((batch, None)))
        };
    }
    if batch.events.len() != 1 {
        return Err(MALFORMED_FRAGMENT);
    }
    let record = batch.events.pop().ok_or(MALFORMED_FRAGMENT)?;
    if record.durable.is_some() {
        return Err(MALFORMED_FRAGMENT);
    }
    let piece = decode_strict::<v5::TrackEventFragment>(&record.event.payload)
        .map_err(|_| MALFORMED_FRAGMENT)?;
    let total = piece.total_bytes as usize;
    let offset = piece.offset as usize;
    let bound = limits::BULK_PIECE_BYTES as usize;
    if total > limits::BULK_MESSAGE_BYTES as usize
        || piece.data.is_empty()
        || offset >= total
        || piece.data.len() > (total - offset).min(bound)
    {
        return Err(MALFORMED_FRAGMENT);
    }
    if fragment.is_none() {
        if offset != 0 {
            return Err(MALFORMED_FRAGMENT);
        }
        let permit = budget
            .try_acquire_owned(total)
            .map_err(|_| Error::ResyncRequired("event transfer budget exhausted"))?;
        *fragment = Some(PartialEvent {
            batch: batch.clone(),
            id: record.event_id.clone(),
            created_ms: record.created_ms,
            bytes: Vec::with_capacity(total),
            total,
            permit,
        });
    }
    let partial = fragment.as_mut().ok_or(MALFORMED_FRAGMENT)?;
    if partial.bytes.len() != offset
        || partial.total != total
        || partial.batch != batch
        || partial.id != record.event_id
        || partial.created_ms != record.created_ms
    {
        return Err(MALFORMED_FRAGMENT);
    }
    partial.bytes.extend_from_slice(&piece.data);
    if partial.bytes.len() != total {
        return Ok(None);
    }
    let partial = fragment.take().ok_or(MALFORMED_FRAGMENT)?;
    let record =
        decode_strict::<v5::EventRecord>(&partial.bytes).map_err(|_| MALFORMED_FRAGMENT)?;
    if record.event_id != partial.id
        || record.created_ms != partial.created_ms
        || record.event.type_name == fragment_type
    {
        return Err(MALFORMED_FRAGMENT);
    }
    batch.events.push(record);
    Ok(Some((batch, Some(partial.permit))))
}

async fn run_track(mut task: TrackTask) {
    let _wake = WakeOnDrop(&task.wake);
    let mut through = 0u64;
    let credit = |ordinal: u64, bytes: usize| {
        let accumulated = task.receipt.get().1.saturating_add(bytes as u64);
        task.receipt.set((ordinal, accumulated));
        task.wake.wake();
    };
    let expected_scope = match &task.kind {
        TrackKind::Index => wire::scope(v5::scope::Target::Machine(v5::Empty {})),
        TrackKind::Session(session) => wire::scope(v5::scope::Target::Session(session.clone())),
        TrackKind::Log(plan) => plan.scope(),
    };
    let delta_budget = task
        .delta_tx
        .as_ref()
        .map(|_| Arc::new(Semaphore::new(DELTA_BUDGET_BYTES)));
    let mut synced = false;
    let mut fragment = None;
    let mut end = Some(task.end);
    let mut finish = |result: Result<(), Error>| {
        if let Some(end) = end.take() {
            let _ = end.send(result);
        }
    };
    loop {
        let Some(event) = until_stopped(
            task.receiver.recv(),
            &task.durable_tx,
            &mut task.cancel,
            &mut finish,
        )
        .await
        else {
            return;
        };
        let Some(event) = event else {
            finish(Err(Error::StreamInterrupted));
            return;
        };
        match event {
            TrackEvent::Frame { subgroup, payload } => {
                let frame_bytes = payload.len();
                let Ok(frame) = decode_strict::<v5::Frame>(&payload) else {
                    if subgroup == 0 {
                        finish(Err(Error::ResyncRequired("malformed track frame")));
                        return;
                    }
                    continue;
                };
                if frame
                    .connection_epoch
                    .as_deref()
                    .is_some_and(|epoch| epoch != task.connection_epoch.as_str())
                {
                    if subgroup == 0 {
                        finish(Err(Error::ResyncRequired(crate::SOURCE_CHANGED)));
                        return;
                    }
                    continue;
                }
                match frame.body {
                    Some(v5::frame::Body::EventBatch(batch)) => {
                        if batch.scope != expected_scope {
                            if subgroup == 0 {
                                finish(Err(Error::ResyncRequired("event track scope changed")));
                                return;
                            }
                            continue;
                        }
                        let keyed = batch.subscription_id.starts_with("delivery:");
                        let droppable = subgroup >= 1
                            || (matches!(task.kind, TrackKind::Session(_))
                                && !keyed
                                && !matches!(task.identity.get(), Some(Some(_)))
                                && frame.delivery_ordinal.is_none()
                                && batch.events.iter().all(|record| record.durable.is_none()));
                        if droppable {
                            if !matches!(task.kind, TrackKind::Session(_)) {
                                continue;
                            }
                            let (Some(delta_tx), Some(delta_budget)) =
                                (&task.delta_tx, &delta_budget)
                            else {
                                continue;
                            };
                            let Ok(permit) = delta_budget.try_acquire_owned(frame_bytes) else {
                                continue;
                            };
                            let Ok(events) = wire::decode_track_batch(batch, &task.source_epoch)
                            else {
                                continue;
                            };
                            if events.is_empty() {
                                continue;
                            }
                            match delta_tx.try_send(Batch {
                                events,
                                _budget: permit,
                            }) {
                                Ok(()) | Err(async_channel::TrySendError::Full(_)) => {}
                                Err(async_channel::TrySendError::Closed(_)) => return,
                            }
                        } else {
                            if !batch.source_epoch.is_empty()
                                && batch.source_epoch != task.source_epoch.as_ref()
                            {
                                finish(Err(Error::ResyncRequired(crate::SOURCE_CHANGED)));
                                return;
                            }
                            let identity = task.identity.get_or_init(|| {
                                if !keyed {
                                    return None;
                                }
                                task.receiver
                                    .receipt_id()
                                    .map(|id| format!("delivery:{id}"))
                            });
                            if keyed != identity.is_some()
                                || identity.as_ref().is_some_and(|id| {
                                    id != &batch.subscription_id
                                        || frame.connection_epoch.as_ref()
                                            != Some(&task.connection_epoch)
                                })
                                || frame.revision != limits::REVISION as u32
                                || (keyed && batch.source_epoch.is_empty())
                                || frame.ledger != Some(v5::LedgerClass::Event as i32)
                                || frame.delivery_ordinal != through.checked_add(1)
                                || through == u64::MAX
                            {
                                finish(Err(Error::ResyncRequired("event track delivery gap")));
                                return;
                            }
                            through += 1;
                            if let Some(id) = identity
                                && task
                                    .connection
                                    .borrow_mut()
                                    .admit_dynamic_event(id, through, frame_bytes as u64)
                                    .is_err()
                            {
                                finish(Err(Error::ResyncRequired(
                                    "event delivery window exceeded",
                                )));
                                return;
                            }
                            let (batch, reassembled) = match assemble_event_batch(
                                &mut fragment,
                                batch,
                                &task.fragment_budget,
                            ) {
                                Ok(Some(complete)) => complete,
                                Ok(None) => {
                                    credit(through, frame_bytes);
                                    continue;
                                }
                                Err(error) => {
                                    finish(Err(error));
                                    return;
                                }
                            };
                            let Some(permit) = reassembled
                                .or_else(|| task.durable_budget.try_acquire(frame_bytes))
                            else {
                                finish(Err(Error::ResyncRequired("event buffer is full")));
                                return;
                            };
                            let decoded = match &mut task.kind {
                                TrackKind::Log(plan) => {
                                    plan.events(batch, &task.source_epoch, &mut synced)
                                }
                                TrackKind::Index | TrackKind::Session(_) => {
                                    wire::decode_track_batch(batch, &task.source_epoch)
                                }
                            };
                            let events = match decoded {
                                Ok(events) => events,
                                Err(Error::ResyncRequired(reason)) => {
                                    finish(Err(Error::ResyncRequired(reason)));
                                    return;
                                }
                                Err(_) => {
                                    finish(Err(Error::ResyncRequired("malformed track event")));
                                    return;
                                }
                            };
                            if events.is_empty() {
                                credit(through, frame_bytes);
                                continue;
                            }
                            let batch = Batch {
                                events,
                                _budget: permit,
                            };
                            let sent = until_stopped(
                                task.durable_tx.send(batch),
                                &task.durable_tx,
                                &mut task.cancel,
                                &mut finish,
                            )
                            .await;
                            if !matches!(sent, Some(Ok(()))) {
                                return;
                            }
                            credit(through, frame_bytes);
                        }
                    }
                    Some(v5::frame::Body::StreamEnd(_)) if subgroup == 0 => {
                        finish(Err(Error::ResyncRequired("track ended")));
                        return;
                    }
                    _ if subgroup == 0 => {
                        finish(Err(Error::ResyncRequired("unexpected track frame")));
                        return;
                    }
                    _ => {}
                }
            }
            TrackEvent::SubgroupEnded { .. } => {}
            TrackEvent::SubgroupReset { subgroup: 0, .. } => {
                finish(Err(Error::ResyncRequired("track subgroup reset")));
                return;
            }
            TrackEvent::SubgroupReset { .. } => {}
            TrackEvent::Oversized { subgroup: 0, .. } => {
                finish(Err(Error::ResyncRequired("track frame oversized")));
                return;
            }
            TrackEvent::Oversized { .. } => {}
            TrackEvent::Done {
                code: PublishDoneStatus::Known(PublishDoneCode::TrackEnded),
                ..
            } => {
                match &task.kind {
                    _ if fragment.is_some() => {
                        finish(Err(Error::ResyncRequired("incomplete event transfer")));
                    }
                    TrackKind::Log(plan) if !(plan.is_finite() && synced) => {
                        finish(Err(Error::ResyncRequired(
                            "stream ended without a complete replay",
                        )));
                    }
                    _ => finish(Ok(())),
                }
                return;
            }
            TrackEvent::Done { code, reason } => {
                finish(Err(Error::ResyncRequired(publish_done_reason(
                    code, &reason,
                ))));
                return;
            }
            TrackEvent::Rejected { code, reason } => {
                finish(Err(Error::ResyncRequired(track_rejected_reason(
                    code, &reason,
                ))));
                return;
            }
            TrackEvent::Failed => {
                let error = match task.cancel.try_recv() {
                    Ok(Some(error)) => error,
                    Ok(None) | Err(_) => Error::ResyncRequired("track failed"),
                };
                finish(Err(error));
                return;
            }
        }
    }
}

async fn until_stopped<T>(
    work: impl Future<Output = T>,
    durable_tx: &async_channel::Sender<Batch>,
    cancel: &mut oneshot::Receiver<Error>,
    finish: &mut impl FnMut(Result<(), Error>),
) -> Option<T> {
    let closed = durable_tx.closed().fuse();
    let cancel = cancel.fuse();
    let work = work.fuse();
    pin_mut!(closed, cancel, work);
    select_biased! {
        _ = closed => None,
        reason = cancel => {
            if let Ok(error) = reason {
                finish(Err(error));
            }
            None
        }
        output = work => Some(output),
    }
}

fn closed_reason(code: Option<u16>, reason: &str) -> &'static str {
    match (code, reason.trim()) {
        (Some(1000), _) => "MoQ session closed (1000 normal)",
        (Some(1001), _) => "MoQ session closed (1001 going away)",
        (Some(1002), _) => "MoQ session closed (1002 malformed)",
        (Some(1003), _) => "MoQ session closed (1003 unsupported)",
        (Some(1008), _) => "MoQ session closed (1008 policy/limit)",
        (Some(1009), _) => "MoQ session closed (1009 frame too large)",
        (Some(1011), _) => "MoQ session closed (1011 internal error)",
        (Some(1012), _) => "MoQ session closed (1012 epoch/restart)",
        (Some(1013), _) => "MoQ session closed (1013 try again later)",
        (Some(4000..=4999), _) => "MoQ session closed (application code)",
        (Some(_), _) => "MoQ session closed (coded)",
        (None, r) if !r.is_empty() => "MoQ session closed (peer reason)",
        (None, _) => "MoQ session closed (transport lost)",
    }
}

pub(crate) fn publish_done_reason(code: PublishDoneStatus, reason: &str) -> &'static str {
    match code {
        PublishDoneStatus::Known(PublishDoneCode::InternalError)
            if reason == "event exceeds transfer bound" =>
        {
            "event exceeds transfer bound"
        }
        PublishDoneStatus::Known(PublishDoneCode::InternalError) => "track internal error",
        PublishDoneStatus::Known(PublishDoneCode::Unauthorized) => crate::TRACK_UNAUTHORIZED,
        PublishDoneStatus::Known(PublishDoneCode::TrackEnded) => "track ended",
        PublishDoneStatus::Known(PublishDoneCode::GoingAway) => "track unavailable",
        PublishDoneStatus::Known(PublishDoneCode::TooFarBehind) => "track fell behind",
        PublishDoneStatus::Unknown(_) if !reason.trim().is_empty() => {
            "track ended with unknown status and peer reason"
        }
        PublishDoneStatus::Unknown(_) => "track ended unexpectedly",
    }
}

fn open_track(carrier: &Carrier, track: String) -> Result<ycoding_moq::TrackReceiver, Error> {
    carrier.subscribe_track(track).map_err(|error| match error {
        ycoding_moq::Error::Closed(_) => Error::Unsent,
        ycoding_moq::Error::Protocol => Error::Protocol(ProtocolError::Malformed),
        _ => Error::Transport("MoQ track subscribe failed"),
    })
}

pub(crate) fn track_rejected_reason(code: u64, _reason: &str) -> &'static str {
    match code {
        REQUEST_ERROR_INTERNAL_ERROR => "track internal error",
        REQUEST_ERROR_UNAUTHORIZED => crate::TRACK_UNAUTHORIZED,
        REQUEST_ERROR_NOT_SUPPORTED => crate::TRACK_NOT_SUPPORTED,
        REQUEST_ERROR_DOES_NOT_EXIST => crate::TRACK_DOES_NOT_EXIST,
        _ => crate::TRACK_REJECTED,
    }
}

fn send_disposition(sent: &AtomicBool) -> Error {
    if sent.load(Ordering::Acquire) {
        Error::Unknown
    } else {
        Error::Unsent
    }
}

async fn yield_now() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if std::mem::replace(&mut yielded, true) {
            return std::task::Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    })
    .await
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    fn test_driver() -> Driver {
        driver_with_budget(Budgets::default())
    }

    fn driver_with_budget(budgets: Budgets) -> Driver {
        configured_driver(budgets, false)
    }

    fn configured_driver(budgets: Budgets, tracks: bool) -> Driver {
        let (source, epoch) = if tracks {
            (crate::tests::SOURCE, crate::tests::EPOCH)
        } else {
            ("source", "epoch")
        };
        let config = |role, peer| Config {
            local_role: role,
            peer_role: peer,
            source_epoch: source.into(),
            connection_epoch: epoch.into(),
            budgets: Budgets::default(),
            authorized_sessions: BTreeSet::new(),
            authorized_workspaces: BTreeSet::new(),
            reservation: None,
            event_types: BTreeSet::new(),
            tracks,
        };
        fn transfer(from: &mut Connection, to: &mut Connection) {
            while let Some(prepared) = from.prepare_handoff(0) {
                let bytes = prepared.frame().encode_to_vec();
                from.handoff(prepared, bytes.len() as u64, 0).unwrap();
                let token = to.admit_incoming(bytes.len() as u64).unwrap();
                to.accept_incoming(&token, decode_strict(&bytes).unwrap(), 0)
                    .unwrap();
            }
        }
        let mut client_config = config(v5::PeerRole::LocalClient, v5::PeerRole::Server);
        client_config.budgets = budgets;
        let mut client = Connection::new(client_config, OPERATIONS.clone(), 0).unwrap();
        let mut server = Connection::new(
            config(v5::PeerRole::Server, v5::PeerRole::LocalClient),
            OPERATIONS.clone(),
            0,
        )
        .unwrap();
        client.start(0).unwrap();
        for _ in 0..4 {
            transfer(&mut client, &mut server);
            transfer(&mut server, &mut client);
        }
        Driver {
            connection: Rc::new(RefCell::new(client)),
            tracks_enabled: tracks,
            source_epoch: Arc::from(source),
            connection_epoch: Some(epoch.into()),
            ready: None,
            start: Instant::now(),
            pending: HashMap::new(),
            read_backlog: VecDeque::new(),
            write_backlog: VecDeque::new(),
            read_streak: 0,
            turns: RequestTurns::default(),
            wake: Arc::new(WaitQueue::new()),
            streams: HashMap::new(),
            retired_streams: VecDeque::new(),
            tracks: HashMap::new(),
            next_track: 0,
            budgets: BudgetPool::new(),
            fragment_budget: Arc::new(Semaphore::new(limits::BULK_MESSAGE_BYTES as usize)),
            close: None,
            stop: Arc::new(Stop::default()),
            witness: None,
        }
    }

    #[compio::test]
    async fn keyed_receive_window_stops_only_the_overrunning_delivery_before_flush() {
        let mut driver = configured_driver(Budgets::default(), true);
        let (carrier, mut peer) =
            crate::tests::carrier_pair(ycoding_moq::Options::new(limits::CLIENT_FRAME_BYTES)).await;
        let requests = peer.take_track_requests().unwrap();
        let mut live = Vec::new();
        for _ in 0..2 {
            let (reply, answer) = oneshot::channel();
            driver.subscribe_track(
                &carrier,
                "session/ses_window/live".into(),
                TrackKind::Session("ses_window".into()),
                reply,
            );
            let sub = answer.await.unwrap().unwrap();
            let request = timeout(Duration::from_secs(5), requests.recv())
                .await
                .unwrap()
                .unwrap();
            let id = format!("delivery:{}", request.receipt_id().unwrap());
            live.push((sub, id, request.accept(1)));
        }
        let send = |index: usize, ordinal| {
            let (_, id, publisher) = &live[index];
            let bytes = crate::tests::track_event_frame(
                id,
                wire::scope(v5::scope::Target::Session("ses_window".into())),
                Some(ordinal),
                vec![crate::tests::durable_text_ended_record(
                    "ses_window",
                    ordinal,
                    150 * 1024,
                )],
            );
            assert!((129 * 1024..=256 * 1024).contains(&bytes.len()));
            assert!(publisher.send(bytes));
        };
        let receive = |index: usize| timeout(Duration::from_secs(5), live[index].0.receive.recv());
        send(0, 1);
        assert!(receive(0).await.unwrap().is_ok());
        send(0, 2);
        assert!(
            receive(0).await.unwrap().is_err(),
            "over-window delivery reached subscriber before any Credit handoff"
        );
        driver.cancel_abandoned().unwrap();
        send(1, 1);
        assert!(receive(1).await.unwrap().is_ok());
        driver.cancel_abandoned().unwrap();
        assert!(driver.connection.borrow().is_established());
        assert!(matches!(
            (&mut live[0].0.terminal).await,
            Ok(Err(Error::ResyncRequired("event delivery window exceeded")))
        ));
    }

    fn test_command(operation: &str) -> (Command, oneshot::Receiver<Result<Domain, Error>>) {
        let request = if operation == "server.get" {
            Request::new(operation, Scope::Machine, wire::object([]), false).unwrap()
        } else {
            Request::new(
                operation,
                Scope::Machine,
                wire::object([("subscription_id", wire::text("sub"))]),
                false,
            )
            .unwrap()
        };
        let (reply, answer) = oneshot::channel();
        (
            Command {
                reservation: None,
                request,
                reply: Reply::Call(reply),
                sent: Arc::new(AtomicBool::new(false)),
            },
            answer,
        )
    }

    #[compio::test]
    async fn witness_marks_a_handed_over_command_list_read_apart_from_every_other_request() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("witness");
        let (carrier, _peer) =
            crate::tests::carrier_pair(ycoding_moq::Options::new(limits::CLIENT_FRAME_BYTES)).await;
        let mut driver = test_driver();
        let (witness, writer) = witness::to_file(&path);
        witness.opened();
        driver.witness = Some(witness);
        let (mut list, _list_answer) = test_command("server.get");
        list.request = Request::new(
            "session.team.shell.list",
            Scope::Session("ses_fixture".into()),
            wire::object([]),
            false,
        )
        .unwrap();
        let (other, _other_answer) = test_command("server.get");
        driver.admit(list);
        driver.admit(other);
        driver.drain_backlog();
        driver.flush(&carrier, &Stop::default()).unwrap();
        driver.flush(&carrier, &Stop::default()).unwrap();
        drop(driver);
        writer.join().unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        let mut kinds: Vec<&str> = written
            .lines()
            .filter_map(|line| line.split_once("\tsent\t"))
            .filter_map(|(_, rest)| rest.split_once('\t').map(|(_, kind)| kind))
            .collect();
        kinds.sort_unstable();
        assert_eq!(kinds, ["list", "other"], "{written}");
    }

    #[compio::test]
    async fn witness_names_a_request_handed_to_the_carrier_once_and_no_abandoned_one() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("witness");
        let (carrier, _peer) =
            crate::tests::carrier_pair(ycoding_moq::Options::new(limits::CLIENT_FRAME_BYTES)).await;
        let mut driver = test_driver();
        let (witness, writer) = witness::to_file(&path);
        witness.opened();
        driver.witness = Some(witness);
        let (abandoned, abandoned_answer) = test_command("server.get");
        let (kept, _kept_answer) = test_command("server.get");
        driver.admit(abandoned);
        driver.admit(kept);
        driver.drain_backlog();
        let identifiers: Vec<String> = driver.pending.keys().cloned().collect();
        assert_eq!(identifiers.len(), 2);
        drop(abandoned_answer);
        driver.flush(&carrier, &Stop::default()).unwrap();
        driver.flush(&carrier, &Stop::default()).unwrap();
        let remaining: Vec<String> = driver.pending.keys().cloned().collect();
        assert_eq!(remaining.len(), 1);
        drop(driver);
        writer.join().unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        let sent: Vec<&str> = written
            .lines()
            .filter_map(|line| line.split_once("\tsent\t").map(|(_, request)| request))
            .collect();
        assert_eq!(sent, [format!("{}\tother", remaining[0])], "{written}");
    }

    fn session_write(
        operation: &str,
        id: &str,
    ) -> (Command, oneshot::Receiver<Result<Domain, Error>>) {
        let (mut command, answer) = test_command("server.get");
        let params = wire::object([("sessionID", wire::text(id))]);
        let body = match operation {
            "session.switchModel" => wire::object([
                ("params", params),
                (
                    "payload",
                    wire::object([(
                        "model",
                        wire::object([
                            ("providerID", wire::text("fixture")),
                            ("id", wire::text("model")),
                            ("variant", wire::text("high")),
                        ]),
                    )]),
                ),
            ]),
            "session.pending.edit" => wire::object([
                (
                    "params",
                    wire::object([
                        ("sessionID", wire::text(id)),
                        ("messageID", wire::text("msg_edit")),
                    ]),
                ),
                (
                    "payload",
                    wire::object([
                        ("expectedRevision", Domain::Number(0.0)),
                        ("text", wire::text("new")),
                    ]),
                ),
            ]),
            "session.prompt" => wire::object([
                ("params", params),
                ("payload", wire::object([("text", wire::text("hello"))])),
            ]),
            _ => wire::object([("params", params)]),
        };
        command.request = Request::new(operation, Scope::Session(id.into()), body, false).unwrap();
        (command, answer)
    }

    #[test]
    fn critical_writes_bounded_burst_under_read_pressure() {
        let mut scheduling = Vec::new();
        for _ in 0..100 {
            let mut driver = test_driver();
            let mut answers = Vec::new();
            for _ in 0..16 {
                let (command, answer) = test_command("server.get");
                driver.admit(command);
                answers.push(answer);
            }
            for i in 0..6 {
                let (command, answer) = session_write("session.interrupt", &format!("ses_{i}"));
                driver.admit(command);
                answers.push(answer);
            }
            let start = Instant::now();
            assert!(driver.drain_backlog());
            for index in 0..7 {
                let now = driver.now();
                let mut connection = driver.connection.borrow_mut();
                let prepared = connection.prepare_handoff(now).unwrap();
                if index == 0 {
                    scheduling.push(start.elapsed());
                }
                let Some(v5::frame::Body::Request(request)) = &prepared.frame().body else {
                    panic!()
                };
                let expected = if index < 6 {
                    "session.interrupt"
                } else {
                    "server.get"
                };
                assert_eq!(
                    OPERATIONS
                        .iter()
                        .find(|op| op.operation_id == request.operation_id)
                        .unwrap()
                        .diagnostic_name,
                    expected
                );
                let size = prepared.frame().encoded_len() as u64;
                connection.handoff(prepared, size, now).unwrap();
            }
        }
        scheduling.sort_unstable();
        eprintln!("interrupt scheduling n=100 p95={:?}", scheduling[94]);
        assert!(
            scheduling[94] < Duration::from_millis(100),
            "interrupt scheduling p95 exceeded 100ms: {:?}",
            scheduling[94]
        );
    }

    #[test]
    fn critical_writes_survive_mixed_saturation() {
        let mut driver = test_driver();
        let mut answers = Vec::new();
        for i in 0..REQUESTS {
            let (command, answer) = test_command(if i % 2 == 0 {
                "server.get"
            } else {
                "index.unsubscribe"
            });
            answers.push(answer);
            driver.admit(command);
        }
        driver.drain_backlog();
        for operation in [
            "session.switchModel",
            "session.prompt",
            "session.pending.edit",
            "session.interrupt",
        ] {
            let (command, answer) = session_write(operation, "ses_a");
            answers.push(answer);
            driver.admit(command);
            assert!(driver.drain_backlog(), "{operation} has no reserved slot");
        }
        assert!(driver.pending.len() <= REQUESTS);
        assert!(
            answers
                .iter_mut()
                .all(|answer| matches!(answer.try_recv(), Ok(None)))
        );
    }

    #[test]
    fn critical_writes_independent_session_decision_bypasses_saturated_ordinary_write() {
        let mut driver = test_driver();
        let mut answers = Vec::new();
        for _ in 0..LANE_CAPACITY {
            let (command, answer) = test_command("index.unsubscribe");
            answers.push(answer);
            driver.admit(command);
        }
        assert!(driver.drain_backlog());
        assert_eq!(driver.pending.len(), LANE_CAPACITY);

        let (pin, pin_answer) = session_write("session.pin", "ses_a");
        answers.push(pin_answer);
        driver.admit(pin);

        let (mut permission, perm_answer) = test_command("server.get");
        permission.request = Request::new(
            "session.permission.reply",
            Scope::Session("ses_a".into()),
            wire::object([
                (
                    "params",
                    wire::object([
                        ("sessionID", wire::text("ses_a")),
                        ("requestID", wire::text("per_1")),
                    ]),
                ),
                ("payload", wire::object([("reply", wire::text("once"))])),
            ]),
            false,
        )
        .unwrap();
        answers.push(perm_answer);
        driver.admit(permission);

        assert!(
            driver.drain_backlog(),
            "independent same-Session decision must not be head-of-line blocked by a saturated ordinary write"
        );
        assert_eq!(driver.pending.len(), LANE_CAPACITY + 1);
        assert_eq!(driver.write_backlog.len(), 1);
        assert_eq!(
            driver.write_backlog[0].request.operation.diagnostic_name,
            "session.pin"
        );
        assert!(
            answers
                .iter_mut()
                .all(|answer| matches!(answer.try_recv(), Ok(None)))
        );
    }

    #[test]
    fn critical_writes_cancel_kill_and_remove_pass_stalled_ordinary_work_once() {
        let control = |operation: &str| {
            let (mut command, answer) = test_command("server.get");
            let (scope, body) = match operation {
                "session.subagent.cancel" => (
                    Scope::Session("ses_a".into()),
                    wire::object([(
                        "params",
                        wire::object([
                            ("parentID", wire::text("ses_a")),
                            ("childID", wire::text("ses_child")),
                        ]),
                    )]),
                ),
                "shell.remove" => (
                    Scope::Location(crate::Location {
                        directory: "/work".into(),
                        workspace_id: None,
                    }),
                    wire::object([
                        ("params", wire::object([("id", wire::text("sh_1"))])),
                        (
                            "query",
                            wire::object([(
                                "location",
                                wire::object([("directory", wire::text("/work"))]),
                            )]),
                        ),
                    ]),
                ),
                "coordination.detach" => (
                    Scope::Machine,
                    wire::object([(
                        "params",
                        wire::object([
                            ("groupID", wire::text("cgrp_1")),
                            ("sessionID", wire::text("ses_member")),
                        ]),
                    )]),
                ),
                _ => (
                    Scope::Machine,
                    wire::object([("params", wire::object([("groupID", wire::text("cgrp_1"))]))]),
                ),
            };
            command.request = Request::new(operation, scope, body, false).unwrap();
            (command, answer)
        };
        for operation in [
            "session.subagent.cancel",
            "shell.remove",
            "coordination.detach",
            "coordination.delete",
        ] {
            let mut driver = test_driver();
            let mut answers = Vec::new();
            for _ in 0..LANE_CAPACITY {
                let (command, answer) = test_command("index.unsubscribe");
                answers.push(answer);
                driver.admit(command);
            }
            assert!(driver.drain_backlog());
            let (stalled, answer) = session_write("session.pin", "ses_a");
            answers.push(answer);
            driver.admit(stalled);
            for _ in 0..2 {
                let (command, answer) = control(operation);
                answers.push(answer);
                driver.admit(command);
                assert!(
                    driver.drain_backlog(),
                    "{operation} waited behind stalled ordinary work"
                );
            }
            assert_eq!(driver.pending.len(), LANE_CAPACITY + 2, "{operation}");
            assert_eq!(driver.write_backlog.len(), 1, "{operation}");
            let now = driver.now();
            let mut connection = driver.connection.borrow_mut();
            let mut sent = Vec::new();
            while let Some(prepared) = connection.prepare_handoff(now) {
                let Some(v5::frame::Body::Request(request)) = &prepared.frame().body else {
                    break;
                };
                let name = OPERATIONS
                    .iter()
                    .find(|op| op.operation_id == request.operation_id)
                    .unwrap()
                    .diagnostic_name
                    .clone();
                let size = prepared.frame().encoded_len() as u64;
                connection.handoff(prepared, size, now).unwrap();
                if name == operation {
                    sent.push(sent.len());
                }
                if sent.len() == 2 {
                    break;
                }
            }
            assert_eq!(
                sent.len(),
                2,
                "{operation} retry was not sent exactly once more"
            );
            assert!(
                answers
                    .iter_mut()
                    .all(|answer| matches!(answer.try_recv(), Ok(None)))
            );
        }
    }

    #[test]
    fn critical_writes_overtake_reads_without_reordering_model_and_prompt() {
        let mut driver = test_driver();
        let mut answers = Vec::new();
        for (command, answer) in [
            test_command("server.get"),
            session_write("session.switchModel", "ses_a"),
            session_write("session.prompt", "ses_a"),
            session_write("session.interrupt", "ses_b"),
        ] {
            answers.push(answer);
            driver.admit(command);
            assert!(driver.drain_backlog());
        }
        for expected in [
            "session.interrupt",
            "session.switchModel",
            "session.prompt",
            "server.get",
        ] {
            let now = driver.now();
            let mut connection = driver.connection.borrow_mut();
            let prepared = connection.prepare_handoff(now).unwrap();
            let Some(v5::frame::Body::Request(request)) = &prepared.frame().body else {
                panic!()
            };
            assert_eq!(
                OPERATIONS
                    .iter()
                    .find(|op| op.operation_id == request.operation_id)
                    .unwrap()
                    .diagnostic_name,
                expected
            );
            let size = prepared.frame().encoded_len() as u64;
            connection.handoff(prepared, size, now).unwrap();
        }
    }

    fn project_read() -> (Command, oneshot::Receiver<Result<Domain, Error>>) {
        let (mut command, answer) = test_command("server.get");
        command.request = Request::new(
            "project.current",
            Scope::Location(crate::Location {
                directory: format!("/fixture/{}", "a".repeat(128)),
                workspace_id: None,
            }),
            wire::object([("query", wire::object([]))]),
            false,
        )
        .unwrap();
        (command, answer)
    }

    #[test]
    fn transport_audit_fitting_read_passes_a_temporarily_blocked_read() {
        let (first, _first) = test_command("server.get");
        let (large, _large) = project_read();
        let (small, _small) = test_command("server.get");
        let cap = large.request.reserve("epoch");
        let small_bytes = small.request.reserve("epoch");
        assert!(2 * small_bytes <= cap);
        let mut driver = driver_with_budget(Budgets {
            normal_queue_bytes: cap,
            ..Budgets::default()
        });
        driver.admit(first);
        assert!(driver.drain_backlog());
        driver.admit(large);
        driver.admit(small);
        assert!(driver.drain_backlog(), "capacity for the sibling is idle");
        assert_eq!(
            driver.connection.borrow().stats().queued_bytes[0],
            2 * small_bytes
        );
        assert_eq!(driver.read_backlog.len(), 1);
        for expected in ["server.get", "server.get", "project.current"] {
            let now = driver.now();
            let prepared = driver.connection.borrow_mut().prepare_handoff(now).unwrap();
            let Some(v5::frame::Body::Request(request)) = &prepared.frame().body else {
                panic!("expected a request")
            };
            let operation = OPERATIONS
                .iter()
                .find(|op| op.operation_id == request.operation_id);
            assert_eq!(operation.unwrap().diagnostic_name, expected);
            let size = prepared.frame().encoded_len() as u64;
            driver
                .connection
                .borrow_mut()
                .handoff(prepared, size, now)
                .unwrap();
            driver.drain_backlog();
        }
        assert!(driver.read_backlog.is_empty());
        assert_eq!(driver.connection.borrow().stats().pending_requests, 3);
    }

    #[test]
    fn transport_audit_permanent_limit_does_not_wait_for_unrelated_settlement() {
        let (first, _first) = test_command("server.get");
        let (large, mut rejected) = project_read();
        let (small, _small) = test_command("server.get");
        let mut driver = driver_with_budget(Budgets {
            normal_window_bytes: large.request.reserve("epoch") - 1,
            ..Budgets::default()
        });
        driver.admit(first);
        assert!(driver.drain_backlog());
        driver.admit(large);
        driver.admit(small);
        driver.drain_backlog();
        assert!(matches!(
            rejected.try_recv(),
            Ok(Some(Err(Error::RequestRejected(ProtocolError::Limit))))
        ));
        assert_eq!(driver.pending.len(), 2);
        assert!(driver.read_backlog.is_empty());
        assert!(!driver.connection.borrow().is_closed());
    }

    #[test]
    fn write_saturation_leaves_read_headroom() {
        let mut driver = test_driver();
        let max = limits::PENDING_REQUESTS as usize;
        let reserve = (max / 4).clamp(1, 8);
        let mut answers = Vec::new();
        for _ in 0..max {
            let (command, answer) = test_command("index.unsubscribe");
            assert_ne!(
                command.request.operation.mutation,
                v5::MutationClass::Read as i32
            );
            answers.push(answer);
            driver.admit(command);
        }
        driver.drain_backlog();
        assert_eq!(driver.pending.len(), max - reserve);
        let (command, mut answer) = test_command("server.get");
        driver.admit(command);
        driver.drain_backlog();
        assert_eq!(driver.pending.len(), max - reserve + 1);
        let id = driver
            .pending
            .keys()
            .max_by_key(|id| id.parse::<u64>().unwrap())
            .unwrap()
            .clone();
        driver.settle(&id, Outcome::Unsent).unwrap();
        assert!(matches!(answer.try_recv(), Ok(Some(Err(Error::Unsent)))));
        assert!(!driver.write_backlog.is_empty());
        drop(answers);
    }

    #[test]
    fn read_backlog_precedes_write_backlog() {
        let mut driver = test_driver();
        let (read, _read_answer) = test_command("server.get");
        let (write, _write_answer) = test_command("index.unsubscribe");
        let read_operation = read.request.operation.operation_id;
        driver.write_backlog.push_back(write);
        driver.read_backlog.push_back(read);
        assert!(driver.drain_backlog());
        let first = driver
            .connection
            .borrow_mut()
            .prepare_handoff(driver.now())
            .unwrap();
        assert!(
            matches!(first.frame().body.as_ref(), Some(v5::frame::Body::Request(request)) if request.operation_id == read_operation)
        );
    }

    #[test]
    fn cancellation_waits_for_tiny_capacity_without_retiring_driver() {
        let mut driver = test_driver();
        let request = Request::new("server.get", Scope::Machine, wire::object([]), false).unwrap();
        let mut ids = Vec::new();
        for _ in 0..limits::PENDING_REQUESTS {
            let id = driver.enqueue(&request).unwrap();
            let now = driver.now();
            let prepared = driver.connection.borrow_mut().prepare_handoff(now).unwrap();
            let bytes = prepared.frame().encoded_len() as u64;
            driver
                .connection
                .borrow_mut()
                .handoff(prepared, bytes, now)
                .unwrap();
            ids.push(id);
        }
        let mut blocked = None;
        for id in ids {
            let now = driver.now();
            match driver.connection.borrow_mut().cancel_request(&id, now) {
                Ok(_) => {}
                Err(ProtocolError::Limit) => {
                    blocked = Some(id);
                    break;
                }
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
        let id = blocked.expect("tiny queue must fill");
        let (reply, answer) = oneshot::channel();
        drop(answer);
        driver.pending.insert(
            id.clone(),
            Pending {
                read: true,
                priority: RequestPriority::Ordinary,
                _reservation: None,
                sent: Arc::new(AtomicBool::new(true)),
                plan: None,
                reply: Reply::Call(reply),
            },
        );
        assert!(driver.cancel_abandoned().is_ok());
        assert!(driver.pending.contains_key(&id));
        assert!(!driver.connection.borrow().is_closed());
    }

    #[test]
    fn fragments_hold_shared_budget_until_complete_or_abandoned() {
        let piece = limits::BULK_PIECE_BYTES as usize;
        let record = v5::EventRecord {
            event_id: "event".into(),
            created_ms: 7,
            durable: Some(v5::DurablePosition {
                aggregate_id: "session".into(),
                sequence: 42,
                version: 1,
            }),
            event: v5::TypedPayload {
                type_name: "example".into(),
                payload: vec![5; piece],
            },
        };
        let bytes = record.encode_to_vec();
        let fragment = |offset: usize| v5::EventBatch {
            subscription_id: "log".into(),
            scope: v5::Scope {
                target: Some(v5::scope::Target::Session("session".into())),
            },
            source_epoch: "source".into(),
            events: vec![v5::EventRecord {
                event_id: record.event_id.clone(),
                created_ms: record.created_ms,
                durable: None,
                event: v5::TypedPayload {
                    type_name: v5::TrackEventFragment::full_name(),
                    payload: v5::TrackEventFragment {
                        total_bytes: bytes.len() as u32,
                        offset: offset as u32,
                        data: bytes[offset..(offset + piece).min(bytes.len())].to_vec(),
                    }
                    .encode_to_vec(),
                },
            }],
        };
        let budget = Arc::new(Semaphore::new(bytes.len()));
        let mut assembling = None;
        assert!(assemble_event_batch(&mut assembling, fragment(piece), &budget).is_err());
        assert!(
            assemble_event_batch(&mut assembling, fragment(0), &budget)
                .unwrap()
                .is_none()
        );
        assert_eq!(budget.available_permits(), 0);
        assert!(assemble_event_batch(&mut None, fragment(0), &budget).is_err());
        assert!(assemble_event_batch(&mut assembling, fragment(0), &budget).is_err());
        drop(assembling.take());
        assert_eq!(budget.available_permits(), bytes.len());
        assert!(
            assemble_event_batch(&mut assembling, fragment(0), &budget)
                .unwrap()
                .is_none()
        );
        let (decoded, permit) = assemble_event_batch(&mut assembling, fragment(piece), &budget)
            .unwrap()
            .unwrap();
        assert_eq!(decoded.events, [record]);
        assert_eq!(budget.available_permits(), 0);
        drop(permit);
        assert_eq!(budget.available_permits(), bytes.len());
    }

    #[test]
    fn allocate_rejects_when_available_is_below_min_stream_budget() {
        let pool = BudgetPool::new();
        let max_slices = CONNECTION_EVENT_CAP / MIN_STREAM_BUDGET_BYTES;
        let mut slices = Vec::with_capacity(max_slices);
        for _ in 0..max_slices {
            slices.push(
                pool.allocate(SESSION_BUDGET_BYTES)
                    .expect("slice within connection cap"),
            );
        }
        assert!(
            pool.allocate(SESSION_BUDGET_BYTES).is_none(),
            "pool must return None when available < MIN_STREAM_BUDGET_BYTES"
        );
        drop(slices.pop());
        assert!(
            pool.allocate(SESSION_BUDGET_BYTES).is_some(),
            "dropping one MIN_STREAM_BUDGET_BYTES slice frees one slot"
        );
    }

    #[test]
    fn allocate_does_not_shrink_existing_slices_when_reclaimable_is_insufficient() {
        let pool = BudgetPool::new();
        let first = pool.allocate(SESSION_BUDGET_BYTES).unwrap();
        let mut rest = Vec::new();
        let remaining_slots =
            (CONNECTION_EVENT_CAP - SESSION_BUDGET_BYTES) / MIN_STREAM_BUDGET_BYTES;
        for _ in 0..remaining_slots {
            rest.push(pool.allocate(MIN_STREAM_BUDGET_BYTES).unwrap());
        }
        let hold = first
            .semaphore
            .try_acquire_owned(SESSION_BUDGET_BYTES - MIN_STREAM_BUDGET_BYTES / 2)
            .unwrap();
        assert!(pool.allocate(SESSION_BUDGET_BYTES).is_none());
        let state = pool.state.lock().unwrap();
        assert_eq!(
            state.slices.get(&first.id).unwrap().bytes,
            SESSION_BUDGET_BYTES
        );
        drop(state);
        drop(hold);
    }

    #[test]
    fn try_acquire_admits_single_valid_server_frame_on_min_budget_slice_when_empty() {
        let pool = BudgetPool::new();
        let slice = pool.allocate(MIN_STREAM_BUDGET_BYTES).unwrap();
        let large_frame = limits::SERVER_FRAME_BYTES as usize;
        assert!(large_frame > MIN_STREAM_BUDGET_BYTES);

        let permit = slice
            .try_acquire(large_frame)
            .expect("empty MIN_STREAM_BUDGET_BYTES slice must admit a single valid SERVER_FRAME_BYTES frame");
        assert!(
            slice.try_acquire(1).is_none(),
            "no second frame may acquire while large frame holds the entire slice"
        );
        drop(permit);

        let small = slice.try_acquire(1024).unwrap();
        assert!(
            slice.try_acquire(large_frame).is_none(),
            "non-empty slice must not overcommit a large frame"
        );
        drop(small);

        assert!(
            slice.try_acquire(large_frame + 1).is_none(),
            "frame exceeding SERVER_FRAME_BYTES must never acquire"
        );
    }

    #[test]
    fn closed_reason_preserves_distinct_close_codes_and_peer_reason_presence() {
        assert_eq!(
            closed_reason(Some(1000), "done"),
            "MoQ session closed (1000 normal)"
        );
        assert_eq!(
            closed_reason(Some(1002), "bad frame"),
            "MoQ session closed (1002 malformed)"
        );
        assert_eq!(
            closed_reason(Some(1008), "limit"),
            "MoQ session closed (1008 policy/limit)"
        );
        assert_eq!(
            closed_reason(Some(1012), "restart"),
            "MoQ session closed (1012 epoch/restart)"
        );
        assert_eq!(
            closed_reason(Some(4409), "app"),
            "MoQ session closed (application code)"
        );
        assert_eq!(
            closed_reason(None, "peer gone"),
            "MoQ session closed (peer reason)"
        );
        assert_eq!(
            closed_reason(None, ""),
            "MoQ session closed (transport lost)"
        );
        assert_eq!(
            publish_done_reason(PublishDoneStatus::Unknown(99), "custom"),
            "track ended with unknown status and peer reason"
        );
    }

    #[test]
    fn abandoned_stream_cleanup_timeout_retires_only_expired_stream_without_closing_connection() {
        let mut driver = test_driver();
        driver.streams.insert(
            "sub-expired".into(),
            Stream {
                plan: StreamPlan::Index,
                scope: v5::Scope {
                    target: Some(v5::scope::Target::Machine(v5::Empty {})),
                },
                delivery: None,
                budget: None,
                synced: true,
                cleanup_at: Some(0),
            },
        );
        let (end_tx, _end_rx) = oneshot::channel();
        let (batches_tx, _batches_rx) = async_channel::bounded(4);
        driver.streams.insert(
            "sub-live".into(),
            Stream {
                plan: StreamPlan::Index,
                scope: v5::Scope {
                    target: Some(v5::scope::Target::Machine(v5::Empty {})),
                },
                delivery: Some(Delivery {
                    end: end_tx,
                    batches: batches_tx,
                }),
                budget: driver.budgets.allocate(INDEX_BUDGET_BYTES),
                synced: true,
                cleanup_at: None,
            },
        );
        driver.start = Instant::now() - Duration::from_millis(limits::DELIVERY_TIMEOUT_MS + 100);

        driver.cancel_abandoned().unwrap();
        assert!(!driver.streams.contains_key("sub-expired"));
        assert!(driver.streams.contains_key("sub-live"));
        assert!(driver.retired_streams.iter().any(|id| id == "sub-expired"));
        assert!(!driver.connection.borrow().is_closed());

        driver
            .events(
                v5::EventBatch {
                    subscription_id: "sub-expired".into(),
                    scope: v5::Scope {
                        target: Some(v5::scope::Target::Machine(v5::Empty {})),
                    },
                    source_epoch: "source".into(),
                    events: Vec::new(),
                },
                64,
            )
            .unwrap();
    }

    #[test]
    fn critical_writes_interrupt_and_remove_bypass_blocked_same_session_decision() {
        let mut driver = test_driver();
        let mut answers = Vec::new();
        // Saturate normal queue bytes (~124 KiB of 128 KiB) so an 8 KiB same-Session decision
        // cannot fit yet, while small interrupt and remove frames still fit.
        let filler_text = "x".repeat(31_000);
        for filler_session in ["ses_fill_1", "ses_fill_2", "ses_fill_3", "ses_fill_4"] {
            let (mut filler, filler_answer) = test_command("server.get");
            filler.request = Request::new(
                "session.prompt",
                Scope::Session(filler_session.into()),
                wire::object([
                    (
                        "params",
                        wire::object([("sessionID", wire::text(filler_session))]),
                    ),
                    (
                        "payload",
                        wire::object([("text", wire::text(&filler_text))]),
                    ),
                ]),
                false,
            )
            .unwrap();
            answers.push(filler_answer);
            driver.admit(filler);
        }
        assert!(driver.drain_backlog());

        let decision_text = "x".repeat(8_000);
        let (mut big_decision, big_answer) = test_command("server.get");
        big_decision.request = Request::new(
            "session.permission.reply",
            Scope::Session("ses_a".into()),
            wire::object([
                (
                    "params",
                    wire::object([
                        ("sessionID", wire::text("ses_a")),
                        ("requestID", wire::text("per_big")),
                    ]),
                ),
                (
                    "payload",
                    wire::object([
                        ("reply", wire::text("once")),
                        ("message", wire::text(&decision_text)),
                    ]),
                ),
            ]),
            false,
        )
        .unwrap();
        answers.push(big_answer);
        driver.admit(big_decision);

        let (mut interrupt, int_answer) = test_command("server.get");
        interrupt.request = Request::new(
            "session.interrupt",
            Scope::Session("ses_a".into()),
            wire::object([("params", wire::object([("sessionID", wire::text("ses_a"))]))]),
            false,
        )
        .unwrap();
        answers.push(int_answer);
        driver.admit(interrupt);

        let (mut remove, rem_answer) = test_command("server.get");
        remove.request = Request::new(
            "session.remove",
            Scope::Session("ses_a".into()),
            wire::object([("params", wire::object([("sessionID", wire::text("ses_a"))]))]),
            false,
        )
        .unwrap();
        answers.push(rem_answer);
        driver.admit(remove);

        assert!(
            driver.drain_backlog(),
            "interrupt and remove must not be head-of-line blocked by a blocked same-Session decision"
        );
        assert_eq!(driver.pending.len(), 6);
        assert_eq!(driver.write_backlog.len(), 1);
        assert_eq!(
            driver.write_backlog[0].request.operation.diagnostic_name,
            "session.permission.reply"
        );
    }
}
