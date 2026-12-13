use super::{
    Clock,
    relay_wire::{
        self as wire, Body, Frame, MAX_CIPHERTEXT_BYTES, MessageDecoder, OrderedCiphertexts,
        RECORD_PLAINTEXT_BYTES, RESET_REASON,
    },
};

#[cfg(test)]
#[path = "relay_shutdown_tests.rs"]
mod shutdown_tests;

use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
use maitake_sync::WaitQueue;
use see::sync as watch;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};
use ycoding_core::{
    dots::noise,
    exec::{TaskError, TaskHandle, spawn},
};

pub const MAX_ACTIVE_STREAMS: usize = 128;
pub const MAX_FAILED_HANDSHAKES: u32 = 8;
pub const HANDSHAKE_FAILURE_COOLDOWN_MS: u64 = 10_000;
pub const MAX_PENDING_VALIDATIONS: usize = 32;
pub const MAX_AUTHORIZATION_BYTES: usize = 4096;
pub const DEFAULT_MAX_STREAM_QUEUED_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_MAX_CARRIER_INBOUND_BYTES: usize = 32 * 1024 * 1024;
const MAX_STREAM_FRAMES: usize = 256;
const MAX_STREAM_MESSAGES: usize = 4096;
const MAX_DISPATCH_STREAMS: usize = MAX_ACTIVE_STREAMS + MAX_PENDING_VALIDATIONS;

type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;

pub trait Cipher: Send + Sync {
    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, ()>;
    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, ()>;
}

impl Cipher for noise::Transport {
    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, ()> {
        noise::Transport::encrypt(self, plaintext).map_err(|_| ())
    }
    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, ()> {
        noise::Transport::decrypt(self, ciphertext).map_err(|_| ())
    }
}

pub type Authorize = Box<dyn FnOnce(noise::PublicKey, String) -> Boxed<Result<(), ()>> + Send>;
pub type Authorizer =
    Arc<dyn Fn(noise::PublicKey, String, String) -> Boxed<Result<(), ()>> + Send + Sync>;
pub struct Accepted {
    pub response: Vec<u8>,
    pub cipher: Arc<dyn Cipher>,
}

pub trait Acceptor: Send + Sync {
    fn accept(
        &self,
        stream_id: &str,
        request: Vec<u8>,
        authorize: Authorize,
    ) -> Boxed<Result<Accepted, ()>>;
}

pub struct NoiseAcceptor {
    pub identity: Arc<noise::Identity>,
    pub environment_id: String,
    pub registration_id: String,
}

impl Acceptor for NoiseAcceptor {
    fn accept(
        &self,
        stream_id: &str,
        request: Vec<u8>,
        authorize: Authorize,
    ) -> Boxed<Result<Accepted, ()>> {
        let identity = self.identity.clone();
        let environment_id = self.environment_id.clone();
        let registration_id = self.registration_id.clone();
        let stream_id = stream_id.to_owned();
        Box::pin(async move {
            let accepted = noise::accept_handshake(
                noise::Accept {
                    identity: &identity,
                    environment_id: &environment_id,
                    registration_id: &registration_id,
                    stream_id: &stream_id,
                    request: &request,
                },
                authorize,
            )
            .await
            .map_err(|_| ())?;
            Ok(Accepted {
                response: accepted.response,
                cipher: Arc::new(accepted.transport),
            })
        })
    }
}

pub enum Delivery {
    Data,
    Control,
}
pub type Output = Arc<dyn Fn(Delivery, Vec<u8>) -> Boxed<Result<(), ()>> + Send + Sync>;
pub type OnChannel = Arc<dyn Fn(Channel) -> Boxed<()> + Send + Sync>;

pub struct Settings {
    pub acceptor: Arc<dyn Acceptor>,
    pub authorize: Authorizer,
    pub output: Output,
    pub clock: Arc<dyn Clock>,
    pub on_channel: OnChannel,
    pub max_stream_queued_bytes: usize,
    pub max_carrier_inbound_bytes: usize,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Closed;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Worker {
    Queue,
    Channel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JoinFailure {
    Panic,
    Cancelled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CloseFailure {
    pub task: u64,
    pub worker: Worker,
    pub kind: JoinFailure,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CloseFailed {
    failures: Vec<CloseFailure>,
}

impl CloseFailed {
    #[cfg(test)]
    pub fn failures(&self) -> &[CloseFailure] {
        &self.failures
    }
}

impl std::fmt::Display for CloseFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Relay close failed for {} tasks",
            self.failures.len()
        )
    }
}

impl std::error::Error for CloseFailed {}

struct TrackedTask {
    task: u64,
    worker: Worker,
    handle: TaskHandle<()>,
}

impl Future for TrackedTask {
    type Output = (u64, Worker, Result<(), TaskError>);

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match Pin::new(&mut self.handle).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(result) => Poll::Ready((self.task, self.worker, result)),
        }
    }
}

#[derive(Default)]
struct Tasks {
    tasks: FuturesUnordered<TrackedTask>,
    next: u64,
    failures: BTreeMap<u64, CloseFailure>,
    result: Option<Result<(), CloseFailed>>,
}

impl Tasks {
    fn has_capacity(&mut self) -> bool {
        let mut cx = Context::from_waker(std::task::Waker::noop());
        while let Poll::Ready(Some(result)) = self.tasks.poll_next_unpin(&mut cx) {
            self.record(result);
        }
        self.tasks.len() + self.failures.len() < MAX_DISPATCH_STREAMS * 2
    }

    fn spawn(&mut self, worker: Worker, future: impl Future<Output = ()> + Send + 'static) {
        let task = self.next;
        self.next += 1;
        self.tasks.push(TrackedTask {
            task,
            worker,
            handle: spawn(future),
        });
    }

    fn record(&mut self, (task, worker, result): (u64, Worker, Result<(), TaskError>)) {
        if let Err(error) = result {
            let kind = if error.is_cancelled() {
                JoinFailure::Cancelled
            } else {
                JoinFailure::Panic
            };
            self.failures
                .insert(task, CloseFailure { task, worker, kind });
        }
    }
}

#[derive(Default)]
struct Queue {
    messages: VecDeque<Vec<u8>>,
    bytes: usize,
    retired: Option<Arc<AtomicUsize>>,
}

impl Queue {
    fn pop(&mut self) -> Option<Vec<u8>> {
        let message = self.messages.pop_front()?;
        self.bytes -= message.capacity();
        if let Some(retired) = &self.retired {
            retired.fetch_sub(message.capacity(), Ordering::Relaxed);
        }
        Some(message)
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        if let Some(retired) = &self.retired {
            retired.fetch_sub(self.bytes, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
struct Frames {
    items: VecDeque<Body>,
    bytes: usize,
    validating: usize,
}

impl Frames {
    fn weight(body: &Body) -> usize {
        match body {
            Body::Data { payload, .. } | Body::Handshake { payload } => payload.capacity(),
            Body::Reset { reason } => reason.capacity(),
            Body::Ack | Body::Resume { .. } | Body::Heartbeat => 0,
        }
    }

    fn pop(&mut self) -> Option<Body> {
        self.validating = 0;
        let body = self.items.pop_front()?;
        self.bytes -= Self::weight(&body);
        if let Body::Handshake { payload } = &body {
            self.validating = payload.capacity();
        }
        Some(body)
    }

    fn retained(&self) -> usize {
        self.bytes + self.validating
    }
}

#[derive(Default)]
struct Inbound {
    ciphertexts: OrderedCiphertexts,
    decoder: MessageDecoder,
}

impl Inbound {
    fn fits(&mut self, limit: usize, other: usize) -> bool {
        let used = self.ciphertexts.pending_bytes() + other;
        if used + self.decoder.buffered_bytes() > limit {
            return false;
        }
        if used + self.decoder.retained_bytes() > limit {
            self.decoder.compact();
        }
        used + self.decoder.retained_bytes() <= limit
    }
}

struct Stream {
    instance: u64,
    cipher: Arc<dyn Cipher>,
    closed: watch::Sender<bool>,
    inbound: Mutex<Inbound>,
    queue: Mutex<Queue>,
    ready: WaitQueue,
    outbound_seq: maitake_sync::Mutex<u32>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[derive(Default)]
struct State {
    streams: HashMap<String, Arc<Stream>>,
    retired_bytes: Arc<AtomicUsize>,
    pending: HashMap<String, u64>,
    failed: u32,
    cooldown_until: Option<u64>,
    closed: bool,
    next_instance: u64,
    next_attempt: u64,
}

struct Inner {
    settings: Settings,
    validations: maitake_sync::Semaphore,
    state: Mutex<State>,
    queues: Mutex<HashMap<String, Frames>>,
    tasks: Mutex<Tasks>,
    drain: maitake_sync::Mutex<()>,
}

pub struct Carrier {
    inner: Arc<Inner>,
}

pub struct Channel {
    stream_id: String,
    stream: Arc<Stream>,
    inner: Arc<Inner>,
}

struct PendingSend<'a>(Option<&'a Channel>);

impl Drop for PendingSend<'_> {
    fn drop(&mut self) {
        if let Some(channel) = self.0 {
            channel
                .inner
                .retire(&channel.stream_id, channel.stream.instance);
        }
    }
}

impl Channel {
    #[cfg(test)]
    pub(super) fn has_unread_messages(&self) -> bool {
        !locked(&self.stream.queue).messages.is_empty()
    }

    #[cfg(test)]
    pub fn stream_id(&self) -> &str {
        &self.stream_id
    }

    pub fn closed(&self) -> watch::Receiver<bool> {
        self.stream.closed.subscribe()
    }

    pub async fn send(&self, message: &[u8]) -> Result<(), Closed> {
        if *self.stream.closed.borrow() {
            return Err(Closed);
        }
        let mut next = self.stream.outbound_seq.lock().await;
        if *self.stream.closed.borrow() {
            return Err(Closed);
        }
        let mut pending = PendingSend(Some(self));
        let framed = wire::frame_message(message).map_err(|_| Closed)?;
        let mut closed = self.closed();
        for chunk in framed.chunks(RECORD_PLAINTEXT_BYTES) {
            let seq = *next;
            if seq == u32::MAX {
                return Err(Closed);
            }
            *next += 1;
            let ciphertext = self.stream.cipher.encrypt(chunk).map_err(|_| Closed)?;
            let frame = wire::encode(&Frame::new(
                &self.stream_id,
                Body::Data {
                    seq,
                    segment_index: 0,
                    segment_count: 1,
                    payload: ciphertext,
                },
            ));
            let mut stop = std::pin::pin!(closed.wait_for(|closed| *closed).fuse());
            let mut send = (self.inner.settings.output)(Delivery::Data, frame).fuse();
            futures_util::select_biased! {
                _ = stop => return Err(Closed),
                result = send => result.map_err(|_| Closed)?,
            }
        }
        pending.0 = None;
        Ok(())
    }

    pub async fn next(&self) -> Option<Vec<u8>> {
        loop {
            let mut notified = std::pin::pin!(self.stream.ready.wait());
            let _ = notified.as_mut().subscribe();
            if let Some(message) = locked(&self.stream.queue).pop() {
                return Some(message);
            }
            if *self.stream.closed.borrow() {
                return None;
            }
            let _ = notified.await;
        }
    }
}

impl Carrier {
    pub fn new(settings: Settings) -> Self {
        Self {
            inner: Arc::new(Inner {
                settings,
                validations: maitake_sync::Semaphore::new(MAX_PENDING_VALIDATIONS),
                state: Mutex::new(State {
                    next_instance: 1,
                    next_attempt: 1,
                    ..State::default()
                }),
                queues: Mutex::new(HashMap::new()),
                tasks: Mutex::new(Tasks::default()),
                drain: maitake_sync::Mutex::new(()),
            }),
        }
    }

    pub fn handle(&self, bytes: &[u8]) {
        self.inner.handle(bytes);
    }

    pub async fn close(&self) -> Result<(), CloseFailed> {
        self.inner.shutdown();
        let _drain = self.inner.drain.lock().await;
        if let Some(result) = &locked(&self.inner.tasks).result {
            return result.clone();
        }
        loop {
            let result =
                std::future::poll_fn(|cx| locked(&self.inner.tasks).tasks.poll_next_unpin(cx))
                    .await;
            let Some(result) = result else { break };
            locked(&self.inner.tasks).record(result);
        }
        let mut tasks = locked(&self.inner.tasks);
        let failures = tasks.failures.values().cloned().collect::<Vec<_>>();
        let result = if failures.is_empty() {
            Ok(())
        } else {
            Err(CloseFailed { failures })
        };
        tasks.result = Some(result.clone());
        result
    }
}

impl Drop for Carrier {
    fn drop(&mut self) {
        self.inner.shutdown();
        locked(&self.inner.tasks).tasks = FuturesUnordered::new();
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        locked(&self.state)
    }

    fn is_closed(&self) -> bool {
        self.state().closed
    }

    fn reset(&self, stream_id: &str) {
        let frame = wire::encode(&Frame::new(
            stream_id,
            Body::Reset {
                reason: RESET_REASON.into(),
            },
        ));
        if (self.settings.output)(Delivery::Control, frame).now_or_never() != Some(Ok(())) {
            tracing::warn!("CCA relay reset could not be queued");
        }
    }

    fn record_failed(&self, state: &mut State) {
        if state.cooldown_until.is_some() {
            return;
        }
        state.failed += 1;
        if state.failed >= MAX_FAILED_HANDSHAKES {
            state.cooldown_until = Some(self.settings.clock.wall() + HANDSHAKE_FAILURE_COOLDOWN_MS);
        }
    }

    fn close_stream(&self, stream_id: &str, instance: Option<u64>) {
        let stream = {
            let mut state = self.state();
            let Some(stream) = state.streams.get(stream_id) else {
                return;
            };
            if instance.is_some_and(|instance| stream.instance != instance) {
                return;
            }
            let stream = state.streams.remove(stream_id).unwrap();
            let _ = stream.closed.send_replace(true);
            *locked(&stream.inbound) = Inbound::default();
            let mut queue = locked(&stream.queue);
            if queue.bytes != 0 {
                state
                    .retired_bytes
                    .fetch_add(queue.bytes, Ordering::Relaxed);
                queue.retired = Some(state.retired_bytes.clone());
            }
            drop(queue);
            stream
        };
        stream.ready.wake_all();
    }

    fn retire(&self, stream_id: &str, instance: u64) {
        let current = self
            .state()
            .streams
            .get(stream_id)
            .is_some_and(|stream| stream.instance == instance);
        if !current {
            return;
        }
        self.close_stream(stream_id, Some(instance));
        self.reset(stream_id);
    }

    fn shutdown(&self) {
        let mut state = self.state();
        state.closed = true;
        state.pending.clear();
        let streams = std::mem::take(&mut state.streams);
        for stream in streams.into_values() {
            let _ = stream.closed.send_replace(true);
            *locked(&stream.queue) = Queue::default();
            *locked(&stream.inbound) = Inbound::default();
            stream.ready.wake_all();
        }
        locked(&self.queues).clear();
    }

    fn inbound_limit(&self, state: &State, queues: &HashMap<String, Frames>, id: &str) -> usize {
        let other = state
            .streams
            .iter()
            .filter(|(key, _)| key.as_str() != id)
            .map(|(_, stream)| {
                let inbound = locked(&stream.inbound);
                locked(&stream.queue).bytes
                    + inbound.ciphertexts.pending_bytes()
                    + inbound.decoder.retained_bytes()
            })
            .sum::<usize>();
        let queued = queues.values().map(Frames::retained).sum::<usize>();
        let stream = if state.streams.contains_key(id) {
            self.settings
                .max_stream_queued_bytes
                .max(MAX_CIPHERTEXT_BYTES)
        } else {
            self.settings.max_stream_queued_bytes
        };
        self.settings
            .max_carrier_inbound_bytes
            .saturating_sub(other + queued + state.retired_bytes.load(Ordering::Relaxed))
            .min(stream.saturating_sub(queues.get(id).map_or(0, Frames::retained)))
    }

    fn handle(self: &Arc<Self>, bytes: &[u8]) {
        if self.is_closed() {
            return;
        }
        let Ok(frame) = wire::decode(bytes) else {
            return;
        };
        let mut state = self.state();
        if state.closed {
            return;
        }
        if matches!(
            frame.body,
            Body::Ack | Body::Resume { .. } | Body::Heartbeat
        ) {
            return;
        }
        let stream_id = frame.stream_id;
        let mut queues = locked(&self.queues);
        let reset = matches!(frame.body, Body::Reset { .. });
        let bytes = Frames::weight(&frame.body);
        let existing = queues.get(&stream_id);
        let limit = self.inbound_limit(&state, &queues, &stream_id);
        if reset
            || bytes > limit
            || state.streams.get(&stream_id).is_some_and(|stream| {
                !locked(&stream.inbound).fits(limit, bytes + locked(&stream.queue).bytes)
            })
            || existing.is_some_and(|queue| queue.items.len() >= MAX_STREAM_FRAMES)
            || (existing.is_none()
                && (queues.len() >= MAX_DISPATCH_STREAMS || !locked(&self.tasks).has_capacity()))
        {
            if let Some(queue) = queues.get_mut(&stream_id) {
                queue.items.clear();
                queue.bytes = 0;
            }
            state.pending.remove(&stream_id);
            drop(queues);
            drop(state);
            self.close_stream(&stream_id, None);
            if !reset {
                self.reset(&stream_id);
            }
            return;
        }
        let start = existing.is_none();
        let queue = queues.entry(stream_id.clone()).or_default();
        queue.bytes += bytes;
        queue.items.push_back(frame.body);
        if !start {
            return;
        }
        drop(queues);
        let inner = self.clone();
        locked(&self.tasks).spawn(Worker::Queue, async move { inner.work(stream_id).await });
        drop(state);
    }

    async fn work(self: Arc<Self>, stream_id: String) {
        loop {
            let frame = {
                let mut queues = locked(&self.queues);
                match queues.get_mut(&stream_id).and_then(Frames::pop) {
                    Some(frame) => frame,
                    None => {
                        queues.remove(&stream_id);
                        return;
                    }
                }
            };
            if !self.is_closed() {
                self.process(&stream_id, frame).await;
            }
        }
    }

    async fn process(self: &Arc<Self>, stream_id: &str, body: Body) {
        match body {
            Body::Handshake { payload } => self.handshake(stream_id, payload).await,
            Body::Data { seq, payload, .. } => self.data(stream_id, seq, payload),
            Body::Reset { .. } | Body::Ack | Body::Resume { .. } | Body::Heartbeat => {}
        }
    }

    async fn handshake(self: &Arc<Self>, stream_id: &str, request: Vec<u8>) {
        enum Verdict {
            Reset,
            Reject,
            Proceed(u64),
        }
        let Ok(_validation) = self.validations.try_acquire(1) else {
            return self.reset(stream_id);
        };
        let wall = self.settings.clock.wall();
        let verdict = {
            let mut state = self.state();
            let cooling = match state.cooldown_until {
                Some(until) if wall < until => true,
                Some(_) => {
                    state.failed = 0;
                    state.cooldown_until = None;
                    false
                }
                None => false,
            };
            if state.closed {
                return;
            }
            if cooling || state.streams.contains_key(stream_id) {
                Verdict::Reset
            } else if state.pending.remove(stream_id).is_some() {
                Verdict::Reject
            } else if state.streams.len() >= MAX_ACTIVE_STREAMS {
                Verdict::Reset
            } else {
                let token = state.next_attempt;
                state.next_attempt += 1;
                state.pending.insert(stream_id.to_owned(), token);
                Verdict::Proceed(token)
            }
        };
        let token = match verdict {
            Verdict::Reset => return self.reset(stream_id),
            Verdict::Reject => {
                self.reset(stream_id);
                let mut state = self.state();
                self.record_failed(&mut state);
                return;
            }
            Verdict::Proceed(token) => token,
        };
        let authorized = Arc::new(AtomicBool::new(false));
        let authorize: Authorize = {
            let authorizer = self.settings.authorize.clone();
            let authorized = authorized.clone();
            let stream_id = stream_id.to_owned();
            Box::new(move |key, authorization| {
                Box::pin(async move {
                    if authorization.is_empty() || authorization.len() > MAX_AUTHORIZATION_BYTES {
                        return Err(());
                    }
                    authorizer(key, authorization, stream_id).await?;
                    authorized.store(true, Ordering::SeqCst);
                    Ok(())
                })
            })
        };
        let completed = self
            .settings
            .acceptor
            .accept(stream_id, request, authorize)
            .await;
        let Accepted { response, cipher } = match completed {
            Ok(completed) => completed,
            Err(()) => {
                let current = {
                    let mut state = self.state();
                    let current = state.pending.get(stream_id) == Some(&token);
                    if current {
                        state.pending.remove(stream_id);
                    }
                    current
                };
                if current {
                    self.reset(stream_id);
                    let mut state = self.state();
                    self.record_failed(&mut state);
                }
                return;
            }
        };
        let mut state = self.state();
        if state.pending.get(stream_id) != Some(&token) || state.closed {
            return;
        }
        state.pending.remove(stream_id);
        if !authorized.load(Ordering::SeqCst) {
            self.record_failed(&mut state);
            drop(state);
            return self.reset(stream_id);
        }
        if state.streams.len() >= MAX_ACTIVE_STREAMS || !locked(&self.tasks).has_capacity() {
            drop(state);
            return self.reset(stream_id);
        }
        let reply = wire::encode(&Frame::new(
            stream_id,
            Body::Handshake { payload: response },
        ));
        if (self.settings.output)(Delivery::Control, reply).now_or_never() != Some(Ok(())) {
            drop(state);
            return self.reset(stream_id);
        }
        let stream = Arc::new(Stream {
            instance: state.next_instance,
            cipher,
            closed: watch::channel(false).0,
            inbound: Mutex::default(),
            queue: Mutex::default(),
            ready: WaitQueue::new(),
            outbound_seq: maitake_sync::Mutex::new(0),
        });
        state.next_instance += 1;
        state.streams.insert(stream_id.to_owned(), stream.clone());
        let channel = Channel {
            stream_id: stream_id.to_owned(),
            stream: stream.clone(),
            inner: self.clone(),
        };
        let inner = self.clone();
        let (stream_id, instance) = (stream_id.to_owned(), stream.instance);
        locked(&self.tasks).spawn(Worker::Channel, async move {
            (inner.settings.on_channel)(channel).await;
            inner.retire(&stream_id, instance);
        });
        drop(state);
    }

    fn data(self: &Arc<Self>, stream_id: &str, seq: u32, payload: Vec<u8>) {
        let stream = self.state().streams.get(stream_id).cloned();
        let Some(stream) = stream else {
            let mut state = self.state();
            if state.pending.remove(stream_id).is_some() {
                self.record_failed(&mut state);
            }
            drop(state);
            return self.reset(stream_id);
        };
        let fail = || {
            self.close_stream(stream_id, Some(stream.instance));
            self.reset(stream_id);
        };
        if payload.len() > MAX_CIPHERTEXT_BYTES {
            return fail();
        }
        let limit = |state: &State| {
            self.inbound_limit(state, &locked(&self.queues), stream_id)
                .min(self.settings.max_stream_queued_bytes)
        };
        let ready = {
            let state = self.state();
            let limit = limit(&state);
            let mut inbound = locked(&stream.inbound);
            if *stream.closed.borrow() {
                return;
            }
            let ready = inbound.ciphertexts.push(seq, payload);
            if inbound.fits(limit, locked(&stream.queue).bytes) {
                ready
            } else {
                Err(wire::Invalid)
            }
        };
        let Ok(ready) = ready else {
            return fail();
        };
        let current = || {
            self.state()
                .streams
                .get(stream_id)
                .is_some_and(|current| Arc::ptr_eq(current, &stream))
        };
        for ciphertext in ready {
            if !current() {
                return;
            }
            let Ok(plaintext) = stream.cipher.decrypt(&ciphertext) else {
                return fail();
            };
            let accepted = {
                let state = self.state();
                let limit = limit(&state);
                let mut inbound = locked(&stream.inbound);
                if *stream.closed.borrow() {
                    return;
                }
                let mut queue = locked(&stream.queue);
                inbound.decoder.push(&plaintext).and_then(|messages| {
                    if !inbound.fits(limit, queue.bytes) {
                        return Err(wire::Invalid);
                    }
                    let delivered = !messages.is_empty();
                    for message in messages {
                        if !inbound.fits(limit, queue.bytes + message.capacity())
                            || queue.messages.len() >= MAX_STREAM_MESSAGES
                        {
                            return Err(wire::Invalid);
                        }
                        queue.bytes += message.capacity();
                        queue.messages.push_back(message);
                    }
                    Ok(delivered)
                })
            };
            match accepted {
                Ok(true) => stream.ready.wake_all(),
                Ok(false) => {}
                Err(_) => return fail(),
            }
        }
    }
}
