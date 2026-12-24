pub mod budgets;
pub mod governor;
pub mod lifecycle;

use futures_channel::oneshot;
use futures_util::{
    FutureExt, Stream, StreamExt,
    future::{Either, select},
    stream::FuturesUnordered,
};
use maitake_sync::WaitQueue;
#[cfg(not(target_os = "macos"))]
use std::collections::HashSet;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    fmt,
    future::Future,
    io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    pin::{Pin, pin},
    sync::{
        Arc, Condvar, LazyLock, Mutex, RwLock, Weak,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    thread::{self, JoinHandle as ThreadHandle},
    time::{Duration, Instant},
};

pub const CORE_JOB_QUEUE_CAPACITY: usize = 4096;
const CORE_JOB_BATCH: usize = 64;
pub const BLOCKING_THREAD_LIMIT: usize = 64;
const BLOCKING_KEEP_ALIVE: Duration = Duration::from_secs(5);
const ASYNCIFY_RECV_TIMEOUT: Duration = Duration::from_secs(10);
const CORE_LAG_BUCKET: Duration = Duration::from_millis(100);
const CORE_RESPONSIVE_LAG: Duration = Duration::from_millis(250);
const READ_UNCLAIMED: u8 = 0;
const READ_STARTED: u8 = 1;
const READ_ABANDONED: u8 = 2;
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_HTTP_CLIENT_ID: u64 = 1;
const NO_REDIRECT_HTTP_CLIENT_ID: u64 = 2;

static SHARED_ASYNCIFY_POOL: LazyLock<compio::driver::AsyncifyPool> = LazyLock::new(|| {
    compio::driver::AsyncifyPool::new(available_parallelism().clamp(4, 16), ASYNCIFY_RECV_TIMEOUT)
});

pub fn shared_proactor_builder() -> compio::driver::ProactorBuilder {
    let mut builder = compio::driver::ProactorBuilder::new();
    builder.reuse_thread_pool(SHARED_ASYNCIFY_POOL.clone());
    builder
}

pub fn build_runtime() -> io::Result<compio::runtime::Runtime> {
    let mut builder = compio::runtime::Runtime::builder();
    builder.with_proactor(shared_proactor_builder());
    builder.build()
}

pub fn drive_runtime_with_heartbeat<F: Future>(
    runtime: &compio::runtime::Runtime,
    future: F,
    mut on_poll_start: impl FnMut(),
    mut on_poll_idle: impl FnMut(),
) -> F::Output {
    runtime.enter(|| {
        let waker = runtime.waker();
        let mut context = Context::from_waker(&waker);
        let mut future = pin!(future);
        loop {
            on_poll_start();
            if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                runtime.run();
                on_poll_idle();
                return output;
            }
            let remaining_tasks = runtime.run();
            on_poll_idle();
            if remaining_tasks {
                runtime.poll_with(Some(Duration::ZERO));
            } else {
                runtime.poll();
            }
        }
    })
}

enum CachedHttpClient {
    Singleton(cyper::Client),
    Scoped(Weak<()>, cyper::Client),
}

thread_local! {
    static COMPOSING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CURRENT_CORE: RefCell<Option<Arc<CoreState>>> = const { RefCell::new(None) };
    static HTTP_CLIENTS: RefCell<HashMap<u64, CachedHttpClient>> = RefCell::new(HashMap::new());
}

static NEXT_HTTP_CLIENT_ID: AtomicU64 = AtomicU64::new(3);

static DEFAULT_HTTP_CLIENT: LazyLock<HttpClient> = LazyLock::new(|| HttpClient {
    id: DEFAULT_HTTP_CLIENT_ID,
    factory: Arc::new(|| http_client_builder().use_rustls_default().build()),
    liveness: HttpClientLiveness::Singleton,
});

static NO_REDIRECT_HTTP_CLIENT: LazyLock<HttpClient> = LazyLock::new(|| HttpClient {
    id: NO_REDIRECT_HTTP_CLIENT_ID,
    factory: Arc::new(|| {
        http_client_builder()
            .use_rustls_default()
            .redirect(cyper::redirect::Policy::none())
            .build()
    }),
    liveness: HttpClientLiveness::Singleton,
});

#[derive(Clone)]
enum HttpClientLiveness {
    Singleton,
    Scoped(Arc<()>),
}

#[derive(Clone)]
pub struct HttpClient {
    id: u64,
    factory: Arc<dyn Fn() -> cyper::Result<cyper::Client> + Send + Sync>,
    liveness: HttpClientLiveness,
}

impl fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpClient").field("id", &self.id).finish()
    }
}

impl HttpClient {
    pub fn new<F>(factory: F) -> Self
    where
        F: Fn() -> cyper::Result<cyper::Client> + Send + Sync + 'static,
    {
        Self {
            id: NEXT_HTTP_CLIENT_ID.fetch_add(1, Ordering::Relaxed),
            factory: Arc::new(factory),
            liveness: HttpClientLiveness::Scoped(Arc::new(())),
        }
    }

    pub fn default_client() -> Self {
        DEFAULT_HTTP_CLIENT.clone()
    }

    pub fn no_redirect() -> Self {
        NO_REDIRECT_HTTP_CLIENT.clone()
    }

    pub fn client(&self) -> cyper::Result<cyper::Client> {
        let cached = HTTP_CLIENTS.with(|clients| {
            let mut map = clients.borrow_mut();
            map.retain(|_, entry| match entry {
                CachedHttpClient::Singleton(_) => true,
                CachedHttpClient::Scoped(weak, _) => weak.strong_count() > 0,
            });
            map.get(&self.id).map(|entry| match entry {
                CachedHttpClient::Singleton(client) | CachedHttpClient::Scoped(_, client) => {
                    client.clone()
                }
            })
        });
        if let Some(client) = cached {
            return Ok(client);
        }
        install_crypto_provider();
        let client = (self.factory)()?;
        HTTP_CLIENTS.with(|clients| {
            let mut map = clients.borrow_mut();
            map.retain(|_, entry| match entry {
                CachedHttpClient::Singleton(_) => true,
                CachedHttpClient::Scoped(weak, _) => weak.strong_count() > 0,
            });
            let entry = match &self.liveness {
                HttpClientLiveness::Singleton => CachedHttpClient::Singleton(client.clone()),
                HttpClientLiveness::Scoped(token) => {
                    CachedHttpClient::Scoped(Arc::downgrade(token), client.clone())
                }
            };
            map.insert(self.id, entry);
        });
        Ok(client)
    }

    pub fn get<U: cyper::IntoUrl>(&self, url: U) -> cyper::Result<cyper::RequestBuilder> {
        self.client()?.get(url)
    }

    pub fn post<U: cyper::IntoUrl>(&self, url: U) -> cyper::Result<cyper::RequestBuilder> {
        self.client()?.post(url)
    }

    pub fn put<U: cyper::IntoUrl>(&self, url: U) -> cyper::Result<cyper::RequestBuilder> {
        self.client()?.put(url)
    }

    pub fn delete<U: cyper::IntoUrl>(&self, url: U) -> cyper::Result<cyper::RequestBuilder> {
        self.client()?.delete(url)
    }

    pub fn patch<U: cyper::IntoUrl>(&self, url: U) -> cyper::Result<cyper::RequestBuilder> {
        self.client()?.patch(url)
    }

    pub fn head<U: cyper::IntoUrl>(&self, url: U) -> cyper::Result<cyper::RequestBuilder> {
        self.client()?.head(url)
    }

    pub fn request<U: cyper::IntoUrl>(
        &self,
        method: http::Method,
        url: U,
    ) -> cyper::Result<cyper::RequestBuilder> {
        self.client()?.request(method, url)
    }

    pub async fn execute(&self, request: cyper::Request) -> cyper::Result<cyper::Response> {
        self.client()?.execute(request).await
    }
}

static GLOBAL_POOL: RwLock<Option<Arc<CorePool>>> = RwLock::new(None);
static GLOBAL_READ_POOL: RwLock<Option<Arc<ReadPool>>> = RwLock::new(None);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DispatchError {
    Full,
    Closed,
}

impl fmt::Display for DispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full => f.write_str("core job queue is full"),
            Self::Closed => f.write_str("core pool is closed"),
        }
    }
}

impl std::error::Error for DispatchError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskError {
    Cancelled,
    Overloaded,
    Panicked,
}

impl TaskError {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    pub fn is_overloaded(&self) -> bool {
        matches!(self, Self::Overloaded)
    }

    pub fn is_panic(&self) -> bool {
        matches!(self, Self::Panicked)
    }
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("task was cancelled"),
            Self::Overloaded => f.write_str("core job queue is overloaded"),
            Self::Panicked => f.write_str("task panicked"),
        }
    }
}

impl std::error::Error for TaskError {}

impl From<compio::runtime::JoinError> for TaskError {
    fn from(error: compio::runtime::JoinError) -> Self {
        match error {
            compio::runtime::JoinError::Cancelled => Self::Cancelled,
            compio::runtime::JoinError::Panicked(_) => Self::Panicked,
        }
    }
}

enum Cancellation {
    Core(oneshot::Sender<()>),
    Queued(Weak<BlockingPool>, u64),
}

enum HandleKind<T> {
    Local(compio::runtime::JoinHandle<T>),
    Remote {
        result: oneshot::Receiver<Result<T, TaskError>>,
        cancel: Option<Cancellation>,
        cancelled: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
    },
    Failed(TaskError),
    Empty,
}

pub(crate) struct Drained<T> {
    queue: async_channel::Receiver<T>,
    settle: fn(T),
}

impl<T> Drained<T> {
    pub(crate) fn new(queue: async_channel::Receiver<T>) -> Self {
        Self::settling(queue, drop)
    }

    pub(crate) fn settling(queue: async_channel::Receiver<T>, settle: fn(T)) -> Self {
        Self { queue, settle }
    }
}

impl<T> std::ops::Deref for Drained<T> {
    type Target = async_channel::Receiver<T>;

    fn deref(&self) -> &Self::Target {
        &self.queue
    }
}

impl<T> Drop for Drained<T> {
    fn drop(&mut self) {
        self.queue.close();
        while let Ok(message) = self.queue.try_recv() {
            (self.settle)(message);
        }
    }
}

#[must_use = "dropping TaskHandle cancels the task; call detach() to run it in the background"]
pub struct TaskHandle<T> {
    kind: HandleKind<T>,
}

impl<T> fmt::Debug for TaskHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskHandle")
            .field("finished", &self.is_finished())
            .finish()
    }
}

impl<T> Unpin for TaskHandle<T> {}

impl<T> TaskHandle<T> {
    pub fn from_local(handle: compio::runtime::JoinHandle<T>) -> Self {
        Self {
            kind: HandleKind::Local(handle),
        }
    }

    fn from_dispatch_error(error: DispatchError) -> Self {
        let task_error = match error {
            DispatchError::Full => TaskError::Overloaded,
            DispatchError::Closed => TaskError::Cancelled,
        };
        Self {
            kind: HandleKind::Failed(task_error),
        }
    }

    pub fn abort(&mut self) {
        match &mut self.kind {
            HandleKind::Local(_) => {
                self.kind = HandleKind::Empty;
            }
            HandleKind::Remote {
                cancel,
                cancelled,
                finished,
                ..
            } => {
                cancelled.store(true, Ordering::Release);
                match cancel.take() {
                    Some(Cancellation::Core(cancel)) => {
                        let _ = cancel.send(());
                    }
                    Some(Cancellation::Queued(pool, id)) => {
                        if let Some(pool) = pool.upgrade()
                            && pool.remove(id)
                        {
                            finished.store(true, Ordering::Release);
                        }
                    }
                    None => {}
                }
            }
            HandleKind::Failed(_) | HandleKind::Empty => {}
        }
    }

    pub fn detach(mut self) {
        match std::mem::replace(&mut self.kind, HandleKind::Empty) {
            HandleKind::Local(handle) => handle.detach(),
            HandleKind::Remote { mut cancel, .. } => {
                drop(cancel.take());
            }
            HandleKind::Failed(_) | HandleKind::Empty => {}
        }
    }

    pub fn is_finished(&self) -> bool {
        match &self.kind {
            HandleKind::Local(handle) => handle.is_finished(),
            HandleKind::Remote { finished, .. } => finished.load(Ordering::Acquire),
            HandleKind::Failed(_) | HandleKind::Empty => true,
        }
    }
}

impl<T> Drop for TaskHandle<T> {
    fn drop(&mut self) {
        self.abort();
        self.kind = HandleKind::Empty;
    }
}

impl<T> Future for TaskHandle<T> {
    type Output = Result<T, TaskError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match &mut self.kind {
            HandleKind::Local(handle) => match Pin::new(handle).poll(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(res) => {
                    self.kind = HandleKind::Empty;
                    Poll::Ready(res.map_err(TaskError::from))
                }
            },
            HandleKind::Remote { result, .. } => match Pin::new(result).poll(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Ok(res)) => {
                    self.kind = HandleKind::Empty;
                    Poll::Ready(res)
                }
                Poll::Ready(Err(_)) => {
                    self.kind = HandleKind::Empty;
                    Poll::Ready(Err(TaskError::Cancelled))
                }
            },
            HandleKind::Failed(error) => {
                let error = *error;
                self.kind = HandleKind::Empty;
                Poll::Ready(Err(error))
            }
            HandleKind::Empty => Poll::Ready(Err(TaskError::Cancelled)),
        }
    }
}

pub use ycoding_store::{WritePriority, with_write_priority};

fn scheduled_jobs<T>(
    decision: async_channel::Receiver<T>,
    session: async_channel::Receiver<T>,
    ordinary: async_channel::Receiver<T>,
) -> impl Stream<Item = T> {
    let mut lanes = [decision, session, ordinary].map(Box::pin);
    let mut decisions = 0u8;
    let mut priority = 0u8;
    futures_util::stream::poll_fn(move |cx| {
        let order = if priority >= 8 && decisions >= 4 {
            [2, 1, 0]
        } else if priority >= 8 {
            [2, 0, 1]
        } else if decisions >= 4 {
            [1, 0, 2]
        } else {
            [0, 1, 2]
        };
        let mut closed = true;
        for index in order {
            match lanes[index].as_mut().poll_next(cx) {
                Poll::Ready(Some(job)) => {
                    decisions = if index == 0 {
                        decisions.saturating_add(1)
                    } else {
                        0
                    };
                    priority = if index == 2 {
                        0
                    } else {
                        priority.saturating_add(1)
                    };
                    return Poll::Ready(Some(job));
                }
                Poll::Pending => closed = false,
                Poll::Ready(None) => {}
            }
        }
        if closed {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    })
}

type CoreJob = Box<dyn FnOnce(&Arc<CoreState>) + Send + 'static>;

struct CoreState {
    write_core: Option<usize>,
    epoch: Instant,
    in_flight: AtomicUsize,
    activity: WaitQueue,
    changed: Arc<WaitQueue>,
    beat_ms: AtomicU64,
    thread: AtomicU32,
    pass_cpu_us: AtomicU64,
    work: Mutex<Work>,
}

#[derive(Clone, Copy, Default)]
struct Work {
    running: Option<(&'static str, Instant)>,
    last: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CoreStall {
    pub role: &'static str,
    pub core: usize,
    pub running: Option<&'static str>,
    pub running_for: Duration,
    pub last: Option<&'static str>,
    pub thread_state: &'static str,
    pub cpu: Option<Duration>,
}

#[cfg(target_os = "macos")]
fn current_thread() -> u32 {
    unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) }
}

#[cfg(not(target_os = "macos"))]
fn current_thread() -> u32 {
    0
}

#[cfg(target_os = "macos")]
fn current_thread_cpu_us() -> Option<u64> {
    let mut used: libc::timespec = unsafe { std::mem::zeroed() };
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut used) } != 0 {
        return None;
    }
    let seconds = u64::try_from(used.tv_sec).ok()?;
    let nanoseconds = u64::try_from(used.tv_nsec).ok()?;
    Some(seconds * 1_000_000 + nanoseconds / 1_000)
}

#[cfg(not(target_os = "macos"))]
fn current_thread_cpu_us() -> Option<u64> {
    None
}

#[cfg(target_os = "macos")]
fn thread_sample(thread: u32) -> (&'static str, Option<u64>) {
    let mut info: libc::thread_basic_info = unsafe { std::mem::zeroed() };
    let mut count = libc::THREAD_BASIC_INFO_COUNT;
    if thread == 0
        || unsafe {
            libc::thread_info(
                thread,
                libc::THREAD_BASIC_INFO as libc::thread_flavor_t,
                (&raw mut info).cast(),
                &raw mut count,
            )
        } != libc::KERN_SUCCESS
    {
        return ("unknown", None);
    }
    let state = match info.run_state {
        libc::TH_STATE_RUNNING => "running",
        libc::TH_STATE_STOPPED => "stopped",
        libc::TH_STATE_WAITING => "waiting",
        libc::TH_STATE_UNINTERRUPTIBLE => "uninterruptible",
        libc::TH_STATE_HALTED => "halted",
        _ => "unknown",
    };
    let used: u64 = [info.user_time, info.system_time]
        .into_iter()
        .map(|time| {
            u64::try_from(time.seconds).unwrap_or(0) * 1_000_000
                + u64::try_from(time.microseconds).unwrap_or(0)
        })
        .sum();
    (state, Some(used))
}

#[cfg(not(target_os = "macos"))]
fn thread_sample(_thread: u32) -> (&'static str, Option<u64>) {
    ("unknown", None)
}

fn work_label<T>() -> &'static str {
    let name = std::any::type_name::<T>();
    let name = name.find("ycoding").map_or(name, |start| &name[start..]);
    let end = name
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
        .unwrap_or(name.len());
    name[..end].trim_end_matches(':')
}

pub fn with_label<F: Future>(label: &'static str, future: F) -> impl Future<Output = F::Output> {
    let mut future = Box::pin(future);
    futures_util::future::poll_fn(move |context| {
        let state = CURRENT_CORE.with_borrow(Clone::clone);
        let previous = state.as_ref().map(|state| state.enter(label));
        let polled = future.as_mut().poll(context);
        if let Some((state, previous)) = state.zip(previous) {
            state.leave(previous);
        }
        polled
    })
}

impl CoreState {
    fn work(&self) -> std::sync::MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn enter(&self, label: &'static str) -> Option<(&'static str, Instant)> {
        let mut work = self.work();
        work.last = Some(label);
        work.running.replace((label, Instant::now()))
    }

    fn leave(&self, previous: Option<(&'static str, Instant)>) {
        self.work().running = previous;
    }

    fn new(write_core: Option<usize>, epoch: Instant, changed: Arc<WaitQueue>) -> Arc<Self> {
        Arc::new(Self {
            write_core,
            epoch,
            in_flight: AtomicUsize::new(0),
            activity: WaitQueue::new(),
            changed,
            beat_ms: AtomicU64::new(0),
            thread: AtomicU32::new(0),
            pass_cpu_us: AtomicU64::new(0),
            work: Mutex::default(),
        })
    }

    fn active_heartbeat_age(&self, now: u64) -> Option<Duration> {
        let since = self.beat_ms.load(Ordering::Acquire).checked_sub(1)?;
        Some(Duration::from_millis(now.saturating_sub(since)))
    }

    fn lag(&self, now: u64) -> Duration {
        self.active_heartbeat_age(now).unwrap_or_default()
    }

    fn sample(&self) -> (&'static str, Option<Duration>) {
        let began = self.pass_cpu_us.load(Ordering::Acquire).checked_sub(1);
        let (state, used) = thread_sample(self.thread.load(Ordering::Acquire));
        let cpu = used
            .zip(began)
            .map(|(used, began)| Duration::from_micros(used.saturating_sub(began)));
        (state, cpu)
    }

    fn drive(&self, runtime: &compio::runtime::Runtime, jobs: impl Future<Output = ()>) {
        self.thread.store(current_thread(), Ordering::Release);
        runtime.enter(|| {
            let waker = runtime.waker();
            let mut context = Context::from_waker(&waker);
            let mut jobs = pin!(jobs);
            loop {
                let started = Instant::now();
                self.pass_cpu_us.store(
                    current_thread_cpu_us().map_or(0, |used| used + 1),
                    Ordering::Release,
                );
                self.beat_ms.store(
                    elapsed_ms_at(self.epoch, started).saturating_add(1),
                    Ordering::Release,
                );
                let done = jobs.as_mut().poll(&mut context).is_ready();
                let runnable = runtime.run();
                self.beat_ms.store(0, Ordering::Release);
                if started.elapsed() >= CORE_RESPONSIVE_LAG {
                    self.changed.wake_all();
                }
                if done {
                    return;
                }
                if runnable {
                    runtime.poll_with(Some(Duration::ZERO));
                } else {
                    runtime.poll();
                }
            }
        });
    }
}

struct ActiveTaskGuard {
    state: Arc<CoreState>,
    _lifecycle: lifecycle::ResourceGuard,
}

impl ActiveTaskGuard {
    fn new(state: Arc<CoreState>) -> Self {
        state.in_flight.fetch_add(1, Ordering::Release);
        Self {
            state,
            _lifecycle: lifecycle::ResourceGuard::new(lifecycle::ResourceClass::Task, 0),
        }
    }
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        if self.state.in_flight.fetch_sub(1, Ordering::Release) == 1 {
            self.state.activity.wake_all();
            self.state.changed.wake_all();
        }
    }
}

fn spawn_tracked_local<F, Fut>(make: F) -> TaskHandle<Fut::Output>
where
    F: FnOnce() -> Fut,
    Fut: Future + 'static,
{
    let guard = CURRENT_CORE.with_borrow(|core| core.clone().map(ActiveTaskGuard::new));
    let future = make();
    let (result_tx, result_rx) = oneshot::channel();
    let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancelled_worker = cancelled.clone();
    let finished = Arc::new(AtomicBool::new(false));
    let done_flag = finished.clone();
    compio::runtime::spawn(with_label(work_label::<Fut>(), async move {
        let outcome = if cancelled_worker.load(Ordering::Acquire) {
            drop(future);
            Err(TaskError::Cancelled)
        } else {
            let mut future = pin!(std::panic::AssertUnwindSafe(future).catch_unwind());
            match select(Pin::new(&mut cancel_rx), future.as_mut()).await {
                Either::Left((Ok(()), _)) => Err(TaskError::Cancelled),
                Either::Left((Err(_), _)) => match future.await {
                    Ok(output) => Ok(output),
                    Err(_) => Err(TaskError::Panicked),
                },
                Either::Right((Ok(output), _)) => Ok(output),
                Either::Right((Err(_), _)) => Err(TaskError::Panicked),
            }
        };
        drop(guard);
        done_flag.store(true, Ordering::Release);
        let _ = result_tx.send(outcome);
    }))
    .detach();
    TaskHandle {
        kind: HandleKind::Remote {
            result: result_rx,
            cancel: Some(Cancellation::Core(cancel_tx)),
            cancelled,
            finished,
        },
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolDiagnostics {
    pub cores: usize,
    pub driver_name: &'static str,
    pub active_tasks: usize,
    pub queue_depths: Vec<usize>,
    pub rejected_jobs: u64,
}

static RETIRING_WORKERS: AtomicUsize = AtomicUsize::new(0);

pub fn retiring_workers() -> usize {
    RETIRING_WORKERS.load(Ordering::Acquire)
}

static JOINS: LazyLock<Arc<BlockingPool>> = LazyLock::new(|| {
    Arc::new(BlockingPool {
        worker_name: "ycoding-retirement",
        ..BlockingPool::with_epoch(2, CORE_JOB_QUEUE_CAPACITY, Instant::now())
    })
});

struct Termination<T> {
    result: Option<io::Result<T>>,
    late: bool,
}

type Completion<T> = Arc<(Mutex<Termination<T>>, Condvar)>;

struct WorkerExit<T: Send + 'static> {
    handle: std::sync::mpsc::Receiver<ThreadHandle<T>>,
    completion: Completion<T>,
}

fn joined<T>(completion: &Completion<T>, result: io::Result<T>) {
    let (lock, changed) = &**completion;
    let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
    if state.late {
        let remaining = RETIRING_WORKERS.fetch_sub(1, Ordering::AcqRel) - 1;
        tracing::info!(remaining, failed = result.is_err(), "late worker retired");
    }
    state.result = Some(result);
    changed.notify_all();
}

impl<T: Send + 'static> Drop for WorkerExit<T> {
    fn drop(&mut self) {
        let Ok(handle) = self.handle.recv() else {
            return;
        };
        let completion = self.completion.clone();
        if let Err(error) = JOINS.enqueue(Box::new(move || {
            let result = handle
                .join()
                .map_err(|_| io::Error::other("worker panicked"));
            joined(&completion, result);
        })) {
            tracing::error!(?error, "native worker join unavailable");
            joined(
                &self.completion,
                Err(io::Error::other("worker join unavailable")),
            );
        }
    }
}

pub struct WorkerThread<T> {
    thread: thread::Thread,
    completion: Completion<T>,
}

impl<T: Send + 'static> WorkerThread<T> {
    pub fn spawn(
        builder: thread::Builder,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> io::Result<Self> {
        let completion = Arc::new((
            Mutex::new(Termination {
                result: None,
                late: false,
            }),
            Condvar::new(),
        ));
        let (send, handle) = std::sync::mpsc::sync_channel(1);
        let owner = completion.clone();
        let worker = builder.spawn(move || {
            let _exit = WorkerExit {
                handle,
                completion: owner,
            };
            work()
        })?;
        let thread = worker.thread().clone();
        send.send(worker)
            .map_err(|_| io::Error::other("worker registration failed"))?;
        Ok(Self { thread, completion })
    }

    fn join(self) -> io::Result<T> {
        self.join_until(Instant::now() + SHUTDOWN_DRAIN_TIMEOUT)
    }

    pub fn is_current(&self) -> bool {
        self.thread.id() == thread::current().id()
    }

    pub fn join_until(self, deadline: Instant) -> io::Result<T> {
        let (lock, changed) = &*self.completion;
        let state = lock.lock().unwrap_or_else(|error| error.into_inner());
        let (mut state, _) = changed
            .wait_timeout_while(
                state,
                deadline.saturating_duration_since(Instant::now()),
                |state| state.result.is_none(),
            )
            .unwrap_or_else(|error| error.into_inner());
        if let Some(result) = state.result.take() {
            return result;
        }
        state.late = true;
        let outstanding = RETIRING_WORKERS.fetch_add(1, Ordering::AcqRel) + 1;
        tracing::error!(
            worker = self.thread.name(),
            outstanding,
            "worker retirement pending"
        );
        Err(io::ErrorKind::TimedOut.into())
    }
}

pub struct CorePool {
    decisions: Vec<async_channel::Sender<CoreJob>>,
    sessions: Vec<async_channel::Sender<CoreJob>>,
    senders: Vec<async_channel::Sender<CoreJob>>,
    core_states: Vec<Arc<CoreState>>,
    epoch: Instant,
    changed: Arc<WaitQueue>,
    threads: Mutex<Vec<WorkerThread<()>>>,
    next_core: AtomicUsize,
    driver_type: compio::driver::DriverType,
    rejected_jobs: AtomicU64,
    kind: PoolKind,
}

#[derive(Clone, Copy)]
enum PoolKind {
    Write,
    Read,
}

fn available_parallelism() -> usize {
    thread::available_parallelism().map_or(1, NonZeroUsize::get)
}

impl fmt::Debug for CorePool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CorePool")
            .field("cores", &self.senders.len())
            .field("driver", &self.driver_name())
            .finish()
    }
}

impl CorePool {
    pub fn default_cores() -> usize {
        available_parallelism().clamp(4, 6) - ReadPool::default_cores()
    }

    pub fn new(cores: usize) -> io::Result<Arc<Self>> {
        Self::new_with_capacity(cores, CORE_JOB_QUEUE_CAPACITY)
    }

    pub(crate) fn new_with_capacity(cores: usize, queue_capacity: usize) -> io::Result<Arc<Self>> {
        Self::start(cores, queue_capacity, PoolKind::Write).map(Arc::new)
    }

    fn start(cores: usize, queue_capacity: usize, kind: PoolKind) -> io::Result<Self> {
        let cores = cores.max(1);
        let queue_capacity = queue_capacity.max(1);
        let proactor_builder = shared_proactor_builder();
        #[cfg(not(target_os = "macos"))]
        let available_cpus = available_parallelism();

        let mut decisions = Vec::with_capacity(cores);
        let mut sessions = Vec::with_capacity(cores);
        let mut senders = Vec::with_capacity(cores);
        let mut core_states = Vec::with_capacity(cores);
        let mut threads: Vec<WorkerThread<()>> = Vec::with_capacity(cores);
        let mut driver_type = compio::driver::DriverType::Poll;
        let epoch = Instant::now();
        let changed = Arc::new(WaitQueue::new());

        for core_id in 0..cores {
            let (tx, rx) = async_channel::bounded::<CoreJob>(queue_capacity);
            let (decision_tx, decision_rx) = async_channel::bounded(queue_capacity.min(64));
            let (session_tx, session_rx) = async_channel::bounded(queue_capacity.min(256));
            decisions.push(decision_tx);
            sessions.push(session_tx);
            let (ready_tx, ready_rx) =
                std::sync::mpsc::sync_channel::<io::Result<compio::driver::DriverType>>(1);
            let worker_proactor = proactor_builder.clone();
            let write_core = matches!(kind, PoolKind::Write).then_some(core_id);
            let core_state = CoreState::new(write_core, epoch, changed.clone());
            let worker_state = core_state.clone();
            let worker_changed = changed.clone();
            let name = match kind {
                PoolKind::Write => format!("ycoding-core-{core_id}"),
                PoolKind::Read => format!("ycoding-read-core-{core_id}"),
            };
            let handle = match WorkerThread::spawn(
                thread::Builder::new()
                    .name(name)
                    .stack_size(8 * 1024 * 1024),
                move || {
                    let mut runtime_builder = compio::runtime::Runtime::builder();
                    runtime_builder.with_proactor(worker_proactor);
                    #[cfg(not(target_os = "macos"))]
                    {
                        let offset = if matches!(kind, PoolKind::Read) {
                            CorePool::default_cores()
                        } else {
                            0
                        };
                        runtime_builder
                            .thread_affinity(HashSet::from([(offset + core_id) % available_cpus]));
                    }
                    let runtime = match runtime_builder.build() {
                        Ok(runtime) => {
                            let _ = ready_tx.send(Ok(runtime.driver_type()));
                            runtime
                        }
                        Err(error) => {
                            let _ = ready_tx.send(Err(error));
                            return;
                        }
                    };
                    CURRENT_CORE.with_borrow_mut(|core| *core = Some(worker_state.clone()));
                    worker_state.drive(&runtime, async {
                        let mut jobs = scheduled_jobs(decision_rx, session_rx, rx);
                        let mut accepted = 0usize;
                        while let Some(job) = jobs.next().await {
                            worker_changed.wake_all();
                            job(&worker_state);
                            accepted += 1;
                            if accepted.is_multiple_of(CORE_JOB_BATCH) {
                                yield_now().await;
                            }
                        }
                        worker_changed.wake_all();
                        let deadline = Instant::now() + SHUTDOWN_DRAIN_TIMEOUT;
                        while worker_state.in_flight.load(Ordering::Relaxed) > 0 {
                            let Some(remaining) = deadline.checked_duration_since(Instant::now())
                            else {
                                break;
                            };
                            if remaining.is_zero() {
                                break;
                            }
                            let waiter = pin!(worker_state.activity.wait());
                            let timer = pin!(compio::time::sleep(remaining));
                            match select(waiter, timer).await {
                                Either::Left(_) => {}
                                Either::Right(_) => break,
                            }
                        }
                    });
                    CURRENT_CORE.with_borrow_mut(|core| *core = None);
                },
            ) {
                Ok(handle) => handle,
                Err(error) => {
                    drop(tx);
                    drop((senders, decisions, sessions));
                    for thread in threads {
                        let _ = thread.join();
                    }
                    return Err(error);
                }
            };
            match ready_rx.recv() {
                Ok(Ok(detected)) => {
                    if core_id == 0 {
                        driver_type = detected;
                    }
                }
                Ok(Err(error)) => {
                    drop(tx);
                    drop((senders, decisions, sessions));
                    for thread in threads {
                        let _ = thread.join();
                    }
                    let _ = handle.join();
                    return Err(error);
                }
                Err(_) => {
                    drop(tx);
                    drop((senders, decisions, sessions));
                    for thread in threads {
                        let _ = thread.join();
                    }
                    let _ = handle.join();
                    return Err(io::Error::other(
                        "compio worker thread exited during startup",
                    ));
                }
            }
            senders.push(tx);
            core_states.push(core_state);
            threads.push(handle);
        }
        Ok(Self {
            decisions,
            sessions,
            senders,
            core_states,
            epoch,
            changed,
            threads: Mutex::new(threads),
            next_core: AtomicUsize::new(0),
            driver_type,
            rejected_jobs: AtomicU64::new(0),
            kind,
        })
    }

    pub fn cores(&self) -> usize {
        self.senders.len()
    }

    pub fn driver_type(&self) -> compio::driver::DriverType {
        self.driver_type
    }

    pub fn driver_name(&self) -> &'static str {
        match self.driver_type {
            compio::driver::DriverType::IoUring => "io_uring",
            compio::driver::DriverType::Poll => "polling",
            compio::driver::DriverType::IOCP => "iocp",
        }
    }

    pub fn diagnostics(&self) -> PoolDiagnostics {
        let active_tasks = self
            .core_states
            .iter()
            .map(|state| state.in_flight.load(Ordering::Relaxed))
            .sum();
        let queue_depths = self
            .senders
            .iter()
            .enumerate()
            .map(|(i, sender)| sender.len() + self.decisions[i].len() + self.sessions[i].len())
            .collect();
        PoolDiagnostics {
            cores: self.senders.len(),
            driver_name: self.driver_name(),
            active_tasks,
            queue_depths,
            rejected_jobs: self.rejected_jobs.load(Ordering::Relaxed),
        }
    }

    /// Cores whose reactor has not completed a heartbeat within `bound`. A core that is
    /// blocked by synchronous work or a busy loop stops beating; idle cores are not stalled.
    pub fn stalled_cores(&self, bound: Duration) -> Vec<usize> {
        self.stalled_cores_at(elapsed_ms(self.epoch), bound)
    }

    fn stalled_cores_at(&self, now: u64, bound: Duration) -> Vec<usize> {
        self.core_states
            .iter()
            .enumerate()
            .filter(|(_, state)| state.lag(now) > bound)
            .map(|(core, _)| core)
            .collect()
    }

    pub fn stall_details(&self, bound: Duration) -> Vec<CoreStall> {
        let role = match self.kind {
            PoolKind::Write => "write",
            PoolKind::Read => "read",
        };
        self.stalled_cores(bound)
            .into_iter()
            .map(|core| {
                let state = &self.core_states[core];
                let (thread_state, cpu) = state.sample();
                let work = state
                    .work
                    .try_lock()
                    .map_or_else(|_| Work::default(), |work| *work);
                CoreStall {
                    role,
                    core,
                    running: work.running.map(|(label, _)| label),
                    running_for: work.running.map_or_else(
                        || state.lag(elapsed_ms(self.epoch)),
                        |(_, since)| since.elapsed(),
                    ),
                    last: work.last,
                    thread_state,
                    cpu,
                }
            })
            .collect()
    }

    pub fn active_heartbeat_age(&self) -> Option<Duration> {
        let now = elapsed_ms(self.epoch);
        self.core_states
            .iter()
            .filter_map(|state| state.active_heartbeat_age(now))
            .max()
    }

    pub fn current_core_id() -> Option<usize> {
        CURRENT_CORE.with_borrow(|core| core.as_ref().and_then(|core| core.write_core))
    }

    fn is_current_core(&self, core: usize) -> bool {
        CURRENT_CORE.with_borrow(|current| {
            current
                .as_ref()
                .is_some_and(|state| Arc::ptr_eq(state, &self.core_states[core]))
        }) && compio::runtime::Runtime::try_current().is_some()
    }

    pub fn install_global(pool: Arc<Self>) {
        *GLOBAL_POOL
            .write()
            .unwrap_or_else(|error| error.into_inner()) = Some(pool);
    }

    pub fn clear_global() {
        *GLOBAL_POOL
            .write()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }

    pub fn global() -> Option<Arc<Self>> {
        GLOBAL_POOL
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn core_for_session(&self, session_id: &str) -> usize {
        session_core_index(session_id, self.senders.len())
    }

    pub fn select_responsive_core(&self, exclude: Option<usize>) -> usize {
        self.ranked_cores(exclude)[0]
    }

    fn ranked_cores(&self, exclude: Option<usize>) -> Vec<usize> {
        self.rank_cores(exclude, CORE_RESPONSIVE_LAG)
    }

    fn rank_cores(&self, exclude: Option<usize>, responsive_lag: Duration) -> Vec<usize> {
        let len = self.senders.len();
        let start = self.next_core.fetch_add(1, Ordering::Relaxed) % len;
        let now = elapsed_ms(self.epoch);
        let mut ranked = (0..len)
            .map(|offset| {
                let core = (start + offset) % len;
                let sender = &self.senders[core];
                let lag = self.core_states[core].lag(now);
                let queued = sender.len();
                let active = self.core_states[core].in_flight.load(Ordering::Relaxed);
                let rank = (
                    sender.is_closed(),
                    lag > responsive_lag,
                    queued >= sender.capacity().unwrap_or(usize::MAX),
                    exclude == Some(core),
                    matches!(self.kind, PoolKind::Read).then_some(active.saturating_add(queued)),
                    queued > 0,
                    queued,
                    active > 0,
                    lag.as_millis() / CORE_LAG_BUCKET.as_millis(),
                );
                (core, rank)
            })
            .collect::<Vec<_>>();
        ranked.sort_by_key(|(_, rank)| *rank);
        ranked.into_iter().map(|(core, _)| core).collect()
    }

    fn build_remote_job<F, Fut>(&self, make: F) -> (CoreJob, TaskHandle<Fut::Output>)
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        let (result_tx, result_rx) = oneshot::channel();
        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_worker = cancelled.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let done_flag = finished.clone();
        let queued = Instant::now();
        let job: CoreJob = Box::new(move |core_state: &Arc<CoreState>| {
            let guard = ActiveTaskGuard::new(core_state.clone());
            ycoding_store::analytics::operations::record(
                ycoding_store::analytics::operations::Metric::CoreQueueWaitMicros,
                queued.elapsed().as_micros().min(u64::MAX as u128) as u64,
                ycoding_store::analytics::operations::Outcome::Ok,
            );
            if cancelled_worker.load(Ordering::Acquire) {
                done_flag.store(true, Ordering::Release);
                let _ = result_tx.send(Err(TaskError::Cancelled));
                return;
            }
            compio::runtime::spawn(with_label(work_label::<Fut>(), async move {
                if cancelled_worker.load(Ordering::Acquire) {
                    drop(guard);
                    done_flag.store(true, Ordering::Release);
                    let _ = result_tx.send(Err(TaskError::Cancelled));
                    return;
                }
                let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(make)) {
                    Ok(future) => {
                        let mut future = pin!(std::panic::AssertUnwindSafe(future).catch_unwind());
                        let mut cancel_rx = cancel_rx;
                        match select(Pin::new(&mut cancel_rx), future.as_mut()).await {
                            Either::Left((Ok(()), _)) => Err(TaskError::Cancelled),
                            Either::Left((Err(_), _)) => match future.await {
                                Ok(output) => Ok(output),
                                Err(_) => Err(TaskError::Panicked),
                            },
                            Either::Right((Ok(output), _)) => Ok(output),
                            Either::Right((Err(_), _)) => Err(TaskError::Panicked),
                        }
                    }
                    Err(_) => Err(TaskError::Panicked),
                };
                drop(guard);
                done_flag.store(true, Ordering::Release);
                let _ = result_tx.send(outcome);
            }))
            .detach();
        });
        let handle = TaskHandle {
            kind: HandleKind::Remote {
                result: result_rx,
                cancel: Some(Cancellation::Core(cancel_tx)),
                cancelled,
                finished,
            },
        };
        (job, handle)
    }

    fn record_rejection(&self, core: usize) {
        let rejected = self.rejected_jobs.fetch_add(1, Ordering::Relaxed) + 1;
        if rejected == 1 || rejected.is_power_of_two() || rejected.is_multiple_of(1024) {
            tracing::warn!(
                core,
                capacity = self.senders[core]
                    .capacity()
                    .unwrap_or(CORE_JOB_QUEUE_CAPACITY),
                queued = self.senders[core].len(),
                reads = matches!(self.kind, PoolKind::Read),
                rejected_jobs = rejected,
                "core job queue full; rejecting task"
            );
        }
    }

    fn try_dispatch(&self, core: usize, job: CoreJob) -> Result<(), DispatchError> {
        match self.senders[core].try_send(job) {
            Ok(()) => Ok(()),
            Err(async_channel::TrySendError::Full(_)) => {
                self.record_rejection(core);
                Err(DispatchError::Full)
            }
            Err(async_channel::TrySendError::Closed(_)) => Err(DispatchError::Closed),
        }
    }

    fn try_dispatch_round_robin(
        &self,
        ranked: &[usize],
        mut job: CoreJob,
    ) -> Result<(), DispatchError> {
        let mut saw_full = false;
        for &core in ranked {
            let sender = &self.senders[core];
            if sender.is_closed() {
                continue;
            }
            match sender.try_send(job) {
                Ok(()) => return Ok(()),
                Err(async_channel::TrySendError::Full(returned)) => {
                    saw_full = true;
                    job = returned;
                }
                Err(async_channel::TrySendError::Closed(returned)) => {
                    job = returned;
                }
            }
        }
        drop(job);
        if saw_full {
            self.record_rejection(ranked[0]);
            Err(DispatchError::Full)
        } else {
            Err(DispatchError::Closed)
        }
    }

    pub fn try_spawn_on_core<F>(
        &self,
        core: usize,
        future: F,
    ) -> Result<TaskHandle<F::Output>, DispatchError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.try_spawn_on_core_local(core, move || future)
    }

    pub fn try_spawn_on_core_local<F, Fut>(
        &self,
        core: usize,
        make: F,
    ) -> Result<TaskHandle<Fut::Output>, DispatchError>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        let core = core % self.senders.len();
        if self.is_current_core(core) && !self.senders[core].is_closed() {
            return Ok(spawn_tracked_local(make));
        }
        let (job, handle) = self.build_remote_job(make);
        self.try_dispatch(core, job)?;
        Ok(handle)
    }

    pub fn try_spawn_for_session<F>(
        &self,
        session_id: &str,
        future: F,
    ) -> Result<TaskHandle<F::Output>, DispatchError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let core = self.core_for_session(session_id);
        self.try_spawn_on_core(core, future)
    }

    pub fn try_spawn_round_robin<F>(
        &self,
        future: F,
    ) -> Result<TaskHandle<F::Output>, DispatchError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let ranked = self.ranked_cores(None);
        if self.is_current_core(ranked[0]) && !self.senders[ranked[0]].is_closed() {
            return Ok(spawn_tracked_local(move || future));
        }
        let (job, handle) = self.build_remote_job(move || future);
        self.try_dispatch_round_robin(&ranked, job)?;
        Ok(handle)
    }

    pub async fn spawn_for_session_bounded<F>(
        &self,
        session_id: &str,
        future: F,
    ) -> Result<TaskHandle<F::Output>, DispatchError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let core = self.core_for_session(session_id);
        if self.is_current_core(core) && !self.senders[core].is_closed() {
            return Ok(spawn_tracked_local(move || future));
        }
        let (job, handle) = self.build_remote_job(move || future);
        self.senders[core]
            .send(job)
            .await
            .map_err(|_| DispatchError::Closed)?;
        Ok(handle)
    }

    pub fn spawn_on_core<F>(&self, core: usize, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.try_spawn_on_core(core, future)
            .unwrap_or_else(TaskHandle::from_dispatch_error)
    }

    pub fn spawn_on_core_local<F, Fut>(&self, core: usize, make: F) -> TaskHandle<Fut::Output>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future + 'static,
        Fut::Output: Send + 'static,
    {
        self.try_spawn_on_core_local(core, make)
            .unwrap_or_else(TaskHandle::from_dispatch_error)
    }

    pub async fn spawn_on_core_bounded<F>(&self, core: usize, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.spawn_write_bounded(core, WritePriority::Ordinary, future)
            .await
    }

    pub async fn spawn_write_bounded<F>(
        &self,
        core: usize,
        priority: WritePriority,
        future: F,
    ) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let core = core % self.senders.len();
        let sender = match priority {
            WritePriority::Decision => &self.decisions[core],
            WritePriority::Session => &self.sessions[core],
            WritePriority::Ordinary => &self.senders[core],
        };
        let future = with_write_priority(priority, future);
        if self.is_current_core(core) && !sender.is_closed() {
            return spawn_tracked_local(move || future);
        }
        let (job, handle) = self.build_remote_job(move || future);
        match sender.send(job).await {
            Ok(()) => handle,
            Err(_) => TaskHandle::from_dispatch_error(DispatchError::Closed),
        }
    }

    /// Runs a read-only job on the healthiest open core, preferring any core other than
    /// `exclude`, with `bound` for queue admission and worker liveness, not handler execution.
    ///
    /// Only responsive cores are offered the job. When every one is full the dispatch waits for
    /// room until `bound` passes (`Overloaded`); when every core is closed it fails at once
    /// (`Cancelled`). A job accepted by a core that then stops beating is abandoned and offered
    /// to another core. An atomic claim lets exactly one attempt start the future, so a read
    /// never runs twice. Once started it is never replayed: a core that stays unresponsive for
    /// `bound` settles the call with `Cancelled`, and dropping the call cancels the job.
    pub async fn read_responsive<F>(
        &self,
        exclude: Option<usize>,
        bound: Duration,
        future: F,
    ) -> Result<F::Output, TaskError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.run_read(exclude, CORE_RESPONSIVE_LAG, bound, future)
            .await
    }

    async fn run_read<F>(
        &self,
        exclude: Option<usize>,
        responsive_lag: Duration,
        bound: Duration,
        future: F,
    ) -> Result<F::Output, TaskError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let slot = Arc::new(Mutex::new(Some(future)));
        let deadline = Instant::now() + bound;
        loop {
            let claim = Arc::new(AtomicU8::new(READ_UNCLAIMED));
            let (started, starting) = oneshot::channel();
            let (job, handle) = self.build_remote_job({
                let slot = Arc::downgrade(&slot);
                let claim = claim.clone();
                move || {
                    let future = claim
                        .compare_exchange(
                            READ_UNCLAIMED,
                            READ_STARTED,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .ok()
                        .and_then(|_| slot.upgrade())
                        .and_then(|slot| {
                            slot.lock()
                                .unwrap_or_else(|error| error.into_inner())
                                .take()
                        });
                    let _ = started.send(());
                    async move {
                        match future {
                            Some(future) => Some(future.await),
                            None => None,
                        }
                    }
                }
            });
            let core = self
                .dispatch_read(exclude, responsive_lag, job, deadline)
                .await?;
            let abandon = || {
                claim
                    .compare_exchange(
                        READ_UNCLAIMED,
                        READ_ABANDONED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
            };
            let watchdog = pin!(async {
                let mut starting = starting.fuse();
                loop {
                    let now = Instant::now();
                    let lag = self.core_states[core].lag(elapsed_ms_at(self.epoch, now));
                    if claim.load(Ordering::Acquire) == READ_STARTED {
                        if lag > bound {
                            return Err(TaskError::Cancelled);
                        }
                        sleep(liveness_wait(bound, lag)).await;
                        continue;
                    }
                    let expired = now >= deadline;
                    if expired || lag > responsive_lag || self.senders[core].is_closed() {
                        if abandon() {
                            return if expired {
                                Err(TaskError::Overloaded)
                            } else {
                                Ok(())
                            };
                        }
                        continue;
                    }
                    let until = deadline.min(now + liveness_wait(responsive_lag, lag));
                    let _ = select(&mut starting, pin!(sleep_until(until))).await;
                }
            });
            match select(handle, watchdog).await {
                Either::Left((Ok(Some(output)), _)) => return Ok(output),
                Either::Left((Ok(None), _)) => {}
                Either::Left((Err(error), _)) if error.is_cancelled() && abandon() => {}
                Either::Left((Err(error), _)) => return Err(error),
                Either::Right((outcome, _)) => outcome?,
            }
        }
    }

    async fn dispatch_read(
        &self,
        exclude: Option<usize>,
        responsive_lag: Duration,
        mut job: CoreJob,
        deadline: Instant,
    ) -> Result<usize, TaskError> {
        loop {
            let mut changed = pin!(self.changed.wait());
            let _ = changed.as_mut().subscribe();
            let ranked = self.rank_cores(exclude, responsive_lag);
            let now = elapsed_ms(self.epoch);
            let mut open = false;
            for &core in &ranked {
                let sender = &self.senders[core];
                if sender.is_closed() {
                    continue;
                }
                open = true;
                if self.core_states[core].lag(now) > responsive_lag {
                    continue;
                }
                match sender.try_send(job) {
                    Ok(()) => return Ok(core),
                    Err(async_channel::TrySendError::Full(returned))
                    | Err(async_channel::TrySendError::Closed(returned)) => job = returned,
                }
            }
            if !open {
                return Err(TaskError::Cancelled);
            }
            if Instant::now() >= deadline || timeout_at(deadline, changed).await.is_err() {
                self.record_rejection(ranked[0]);
                return Err(TaskError::Overloaded);
            }
        }
    }

    pub fn spawn_for_session<F>(&self, session_id: &str, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.try_spawn_for_session(session_id, future)
            .unwrap_or_else(TaskHandle::from_dispatch_error)
    }

    pub fn spawn_round_robin<F>(&self, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.try_spawn_round_robin(future)
            .unwrap_or_else(TaskHandle::from_dispatch_error)
    }

    pub fn shutdown(&self) {
        for sender in self
            .senders
            .iter()
            .chain(&self.decisions)
            .chain(&self.sessions)
        {
            sender.close();
        }
        self.changed.wake_all();
        let threads = std::mem::take(
            &mut *self
                .threads
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        let deadline = Instant::now() + SHUTDOWN_DRAIN_TIMEOUT + Duration::from_millis(500);
        for handle in threads {
            if !handle.is_current()
                && let Err(error) = handle.join_until(deadline)
            {
                tracing::error!(%error, "core reactor shutdown failed");
            }
        }
    }
}

impl Drop for CorePool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn liveness_wait(bound: Duration, lag: Duration) -> Duration {
    bound
        .saturating_sub(lag)
        .saturating_add(Duration::from_millis(1))
}

pub struct ReadPool(CorePool);

impl ReadPool {
    pub fn new(cores: usize) -> io::Result<Arc<Self>> {
        CorePool::start(cores, CORE_JOB_QUEUE_CAPACITY, PoolKind::Read)
            .map(|pool| Arc::new(Self(pool)))
    }

    pub fn default_cores() -> usize {
        2
    }

    pub fn install_global(pool: Arc<Self>) {
        *GLOBAL_READ_POOL
            .write()
            .unwrap_or_else(|error| error.into_inner()) = Some(pool);
    }

    pub fn clear_global() {
        *GLOBAL_READ_POOL
            .write()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }

    pub fn global() -> Option<Arc<Self>> {
        GLOBAL_READ_POOL
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn stalled_cores(&self, bound: Duration) -> Vec<usize> {
        self.0.stalled_cores(bound)
    }

    pub fn stall_details(&self, bound: Duration) -> Vec<CoreStall> {
        self.0.stall_details(bound)
    }

    pub fn active_heartbeat_age(&self) -> Option<Duration> {
        self.0.active_heartbeat_age()
    }

    pub fn diagnostics(&self) -> PoolDiagnostics {
        self.0.diagnostics()
    }

    pub async fn run_responsive<F>(
        &self,
        bound: Duration,
        future: F,
    ) -> Result<F::Output, TaskError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.0
            .run_read(None, bound.min(CORE_RESPONSIVE_LAG), bound, future)
            .await
    }

    pub fn shutdown(&self) {
        self.0.shutdown();
    }
}

pub fn install_crypto_provider() {
    let _ = compio::rustls::crypto::ring::default_provider().install_default();
}

pub fn set_nonblocking_pipes(child: &compio::process::Child) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        fn set(fd: std::os::fd::RawFd) -> io::Result<()> {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags == -1 {
                return Err(io::Error::last_os_error());
            }
            if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        if let Some(stdin) = &child.stdin {
            set(stdin.as_raw_fd())?;
        }
        if let Some(stdout) = &child.stdout {
            set(stdout.as_raw_fd())?;
        }
        if let Some(stderr) = &child.stderr {
            set(stderr.as_raw_fd())?;
        }
    }
    #[cfg(not(unix))]
    let _ = child;
    Ok(())
}

pub fn http_client_builder() -> cyper::ClientBuilder {
    install_crypto_provider();
    cyper::Client::builder()
}

pub fn http_client() -> cyper::Result<cyper::Client> {
    install_crypto_provider();
    cyper::Client::new()
}

pub fn session_core_index(session_id: &str, cores: usize) -> usize {
    let cores = cores.max(1);
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in session_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (hash as usize) % cores
}

pub fn try_spawn<F>(future: F) -> Result<TaskHandle<F::Output>, DispatchError>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    if compio::runtime::Runtime::try_current().is_some() {
        Ok(spawn_local(future))
    } else if let Some(pool) = CorePool::global() {
        pool.try_spawn_round_robin(future)
    } else {
        Ok(spawn_local(future))
    }
}

pub fn spawn<F>(future: F) -> TaskHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    try_spawn(future).unwrap_or_else(TaskHandle::from_dispatch_error)
}

pub fn try_spawn_on_pool<F>(future: F) -> Result<TaskHandle<F::Output>, DispatchError>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    if let Some(pool) = CorePool::global() {
        pool.try_spawn_round_robin(future)
    } else if compio::runtime::Runtime::try_current().is_some() {
        Ok(spawn_local(future))
    } else {
        Err(DispatchError::Closed)
    }
}

pub fn spawn_on_pool<F>(future: F) -> TaskHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    try_spawn_on_pool(future).unwrap_or_else(TaskHandle::from_dispatch_error)
}

pub fn spawn_local<F>(future: F) -> TaskHandle<F::Output>
where
    F: Future + 'static,
{
    spawn_tracked_local(move || Box::pin(future))
}

pub fn try_spawn_pinned<F>(
    session_id: &str,
    future: F,
) -> Result<TaskHandle<F::Output>, DispatchError>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    if let Some(pool) = CorePool::global() {
        pool.try_spawn_for_session(session_id, future)
    } else {
        Ok(spawn_local(future))
    }
}

pub async fn spawn_pinned_bounded<F>(
    session_id: &str,
    future: F,
) -> Result<TaskHandle<F::Output>, DispatchError>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    if let Some(pool) = CorePool::global() {
        pool.spawn_for_session_bounded(session_id, future).await
    } else {
        Ok(spawn_local(future))
    }
}

pub fn spawn_pinned<F>(session_id: &str, future: F) -> TaskHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    try_spawn_pinned(session_id, future).unwrap_or_else(TaskHandle::from_dispatch_error)
}

const BLOCKING_DECISION_QUEUE_RESERVE: usize = 64;
const BLOCKING_SESSION_QUEUE_RESERVE: usize = 256;
const BLOCKING_DECISION_WORKER_RESERVE: usize = 4;
const BLOCKING_SESSION_WORKER_RESERVE: usize = 4;
const BLOCKING_DECISION_BURST: u8 = 4;
const BLOCKING_PRIORITY_BURST: u8 = 8;

type BlockingJob = Box<dyn FnOnce() + Send + 'static>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockingWorkerTier {
    General,
    Session,
    Decision,
}

struct BlockingQueue {
    jobs: [BTreeMap<u64, (Instant, BlockingJob)>; 3],
    next: u64,
    threads: [usize; 3],
    idle: [usize; 3],
    consecutive_decisions: u8,
    consecutive_priority: u8,
}

impl BlockingQueue {
    fn total_jobs(&self) -> usize {
        self.jobs.iter().map(BTreeMap::len).sum()
    }

    fn total_threads(&self) -> usize {
        self.threads.iter().sum()
    }

    fn total_idle(&self) -> usize {
        self.idle.iter().sum()
    }

    fn has_eligible(&self, tier: BlockingWorkerTier) -> bool {
        self.jobs[tier as usize..]
            .iter()
            .any(|jobs| !jobs.is_empty())
    }

    fn has_idle_capacity(&self, priority: WritePriority) -> bool {
        let decision = self.jobs[WritePriority::Decision as usize].len();
        let session_and_decision = self.jobs[WritePriority::Session as usize].len() + decision;
        match priority {
            WritePriority::Ordinary => {
                self.idle[BlockingWorkerTier::General as usize] >= self.total_jobs()
            }
            WritePriority::Session => {
                self.idle[BlockingWorkerTier::Session as usize] >= session_and_decision
                    || self.idle[BlockingWorkerTier::General as usize]
                        + self.idle[BlockingWorkerTier::Session as usize]
                        >= self.total_jobs()
            }
            WritePriority::Decision => {
                self.idle[BlockingWorkerTier::Decision as usize] >= decision
                    || self.idle[BlockingWorkerTier::Session as usize]
                        + self.idle[BlockingWorkerTier::Decision as usize]
                        >= session_and_decision
                    || self.total_idle() >= self.total_jobs()
            }
        }
    }

    fn pop(&mut self, tier: BlockingWorkerTier) -> Option<(Instant, BlockingJob)> {
        match tier {
            BlockingWorkerTier::Decision => self.jobs[WritePriority::Decision as usize]
                .pop_first()
                .map(|(_, item)| item),
            BlockingWorkerTier::Session => {
                let order = if self.consecutive_decisions >= BLOCKING_DECISION_BURST {
                    [WritePriority::Session, WritePriority::Decision]
                } else {
                    [WritePriority::Decision, WritePriority::Session]
                };
                for priority in order {
                    if let Some((_, item)) = self.jobs[priority as usize].pop_first() {
                        self.consecutive_decisions = if priority == WritePriority::Decision {
                            self.consecutive_decisions.saturating_add(1)
                        } else {
                            0
                        };
                        self.consecutive_priority = self.consecutive_priority.saturating_add(1);
                        return Some(item);
                    }
                }
                None
            }
            BlockingWorkerTier::General => {
                let order = if self.consecutive_priority >= BLOCKING_PRIORITY_BURST
                    && self.consecutive_decisions >= BLOCKING_DECISION_BURST
                {
                    [
                        WritePriority::Ordinary,
                        WritePriority::Session,
                        WritePriority::Decision,
                    ]
                } else if self.consecutive_priority >= BLOCKING_PRIORITY_BURST {
                    [
                        WritePriority::Ordinary,
                        WritePriority::Decision,
                        WritePriority::Session,
                    ]
                } else if self.consecutive_decisions >= BLOCKING_DECISION_BURST {
                    [
                        WritePriority::Session,
                        WritePriority::Decision,
                        WritePriority::Ordinary,
                    ]
                } else {
                    [
                        WritePriority::Decision,
                        WritePriority::Session,
                        WritePriority::Ordinary,
                    ]
                };
                for priority in order {
                    if let Some((_, item)) = self.jobs[priority as usize].pop_first() {
                        self.consecutive_decisions = if priority == WritePriority::Decision {
                            self.consecutive_decisions.saturating_add(1)
                        } else {
                            0
                        };
                        self.consecutive_priority = if priority == WritePriority::Ordinary {
                            0
                        } else {
                            self.consecutive_priority.saturating_add(1)
                        };
                        return Some(item);
                    }
                }
                None
            }
        }
    }
}

// Blocking work never shares a pool with the core reactors: compio's shared asyncify pool
// spins the submitting reactor thread while every worker is busy, so long-held blocking jobs
// could stop a core from polling anything else. This pool queues instead, and a submitting
// thread only ever takes the queue lock.
struct BlockingPool {
    queue: Mutex<BlockingQueue>,
    ready: Condvar,
    limit: usize,
    capacity: usize,
    epoch: Instant,
    oldest_queued_ms: AtomicU64,
    progress_ms: AtomicU64,
    rejecting_since_ms: AtomicU64,
    read_workers: Option<AtomicUsize>,
    worker_name: &'static str,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BlockingPoolDiagnostics {
    pub active_workers: usize,
    pub queued_jobs: usize,
    pub threads: usize,
}

static BLOCKING: LazyLock<Arc<BlockingPool>> = LazyLock::new(|| {
    BlockingPool::new(
        available_parallelism()
            .saturating_mul(4)
            .clamp(32, BLOCKING_THREAD_LIMIT),
        CORE_JOB_QUEUE_CAPACITY,
    )
});
static COMPOSITION_BLOCKING: LazyLock<Arc<BlockingPool>> = LazyLock::new(|| {
    Arc::new(BlockingPool {
        worker_name: "ycoding-compose-blocking",
        ..BlockingPool::with_epoch(available_parallelism().clamp(2, 4), 64, Instant::now())
    })
});

pub fn bind_composition_thread() {
    COMPOSING.set(true);
}

static READ_BLOCKING: LazyLock<Arc<BlockingPool>> = LazyLock::new(|| {
    Arc::new(BlockingPool {
        read_workers: Some(AtomicUsize::new(0)),
        ..BlockingPool::with_epoch(
            available_parallelism().clamp(4, 8),
            CORE_JOB_QUEUE_CAPACITY,
            Instant::now(),
        )
    })
});

static PROJECTIONS: LazyLock<Arc<BlockingPool>> = LazyLock::new(|| {
    Arc::new(BlockingPool {
        worker_name: "ycoding-projection",
        ..BlockingPool::with_epoch(available_parallelism().clamp(5, 8), 64, Instant::now())
    })
});

pub fn submit_projection(job: impl FnOnce() + Send + 'static) -> Result<(), DispatchError> {
    PROJECTIONS.enqueue(Box::new(job)).map(drop)
}

pub fn blocking_diagnostics() -> BlockingPoolDiagnostics {
    let mut totals = BlockingPoolDiagnostics::default();
    for pool in [
        LazyLock::get(&BLOCKING),
        LazyLock::get(&PROJECTIONS),
        LazyLock::get(&COMPOSITION_BLOCKING),
    ]
    .into_iter()
    .flatten()
    {
        let stats = pool.diagnostics();
        totals.active_workers = totals.active_workers.saturating_add(stats.active_workers);
        totals.queued_jobs = totals.queued_jobs.saturating_add(stats.queued_jobs);
        totals.threads = totals.threads.saturating_add(stats.threads);
    }
    totals
}

pub fn read_blocking_diagnostics() -> BlockingPoolDiagnostics {
    LazyLock::get(&READ_BLOCKING)
        .map_or_else(BlockingPoolDiagnostics::default, |pool| pool.diagnostics())
}

/// Whether the `ycoding-blocking` pool has stopped making progress: a queued job has waited
/// at least `bound` for a worker, or submissions have been rejected as full for at least
/// `bound` without any job completing. Running jobs alone never count, so long but progressing
/// blocking work and short bursts stay healthy.
pub fn blocking_pool_stalled(bound: Duration) -> bool {
    LazyLock::get(&BLOCKING).is_some_and(|pool| pool.stalled(bound))
        || LazyLock::get(&PROJECTIONS).is_some_and(|pool| pool.stalled(bound))
        || LazyLock::get(&COMPOSITION_BLOCKING).is_some_and(|pool| pool.stalled(bound))
}

pub fn read_blocking_pool_stalled(bound: Duration) -> bool {
    LazyLock::get(&READ_BLOCKING).is_some_and(|pool| pool.stalled(bound))
}

pub fn blocking_oldest_wait_ms() -> u64 {
    [
        LazyLock::get(&BLOCKING),
        LazyLock::get(&PROJECTIONS),
        LazyLock::get(&COMPOSITION_BLOCKING),
        LazyLock::get(&READ_BLOCKING),
    ]
    .into_iter()
    .flatten()
    .map(|pool| pool.oldest_wait_ms())
    .max()
    .unwrap_or(0)
}

impl BlockingPool {
    fn diagnostics(&self) -> BlockingPoolDiagnostics {
        let queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        let threads = queue.total_threads();
        BlockingPoolDiagnostics {
            active_workers: threads.saturating_sub(queue.total_idle()),
            queued_jobs: queue.total_jobs(),
            threads,
        }
    }

    fn new(limit: usize, capacity: usize) -> Arc<Self> {
        Arc::new(Self::with_epoch(limit, capacity, Instant::now()))
    }

    fn with_epoch(limit: usize, capacity: usize, epoch: Instant) -> Self {
        Self {
            queue: Mutex::new(BlockingQueue {
                jobs: Default::default(),
                next: 0,
                threads: [0; 3],
                idle: [0; 3],
                consecutive_decisions: 0,
                consecutive_priority: 0,
            }),
            ready: Condvar::new(),
            limit,
            capacity,
            epoch,
            oldest_queued_ms: AtomicU64::new(0),
            progress_ms: AtomicU64::new(0),
            rejecting_since_ms: AtomicU64::new(0),
            read_workers: None,
            worker_name: "ycoding-blocking",
        }
    }

    fn queue_reserve(&self, priority: WritePriority) -> usize {
        match priority {
            WritePriority::Ordinary => 0,
            WritePriority::Session => self.capacity.min(BLOCKING_SESSION_QUEUE_RESERVE),
            WritePriority::Decision => self.capacity.min(BLOCKING_DECISION_QUEUE_RESERVE),
        }
    }

    fn worker_reserve(&self, tier: BlockingWorkerTier) -> usize {
        match tier {
            BlockingWorkerTier::General => self.limit,
            BlockingWorkerTier::Session => self.limit.min(BLOCKING_SESSION_WORKER_RESERVE),
            BlockingWorkerTier::Decision => self.limit.min(BLOCKING_DECISION_WORKER_RESERVE),
        }
    }

    fn mark(&self, at: Instant) -> u64 {
        elapsed_ms_at(self.epoch, at).saturating_add(1)
    }

    fn publish_oldest(&self, queue: &BlockingQueue) {
        let oldest = queue
            .jobs
            .iter()
            .filter_map(|jobs| jobs.first_key_value().map(|(_, (queued, _))| *queued))
            .min()
            .map_or(0, |queued| self.mark(queued));
        self.oldest_queued_ms.store(oldest, Ordering::Release);
    }

    fn oldest_wait_ms(&self) -> u64 {
        let oldest = self.oldest_queued_ms.load(Ordering::Acquire);
        if oldest == 0 {
            return 0;
        }
        let now = self.mark(Instant::now());
        now.saturating_sub(oldest)
    }

    fn stalled(&self, bound: Duration) -> bool {
        let bound = u64::try_from(bound.as_millis()).unwrap_or(u64::MAX);
        let now = self.mark(Instant::now());
        let oldest = self.oldest_queued_ms.load(Ordering::Acquire);
        let rejecting = self.rejecting_since_ms.load(Ordering::Acquire);
        let progress = self.progress_ms.load(Ordering::Acquire);
        [oldest, rejecting]
            .into_iter()
            .any(|since| since != 0 && now.saturating_sub(since.max(progress)) >= bound)
    }

    fn remove(&self, id: u64) -> bool {
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        let removed_item = queue.jobs.iter_mut().find_map(|jobs| jobs.remove(&id));
        let removed = removed_item.is_some();
        if removed {
            self.publish_oldest(&queue);
            self.rejecting_since_ms.store(0, Ordering::Release);
            lifecycle::Registry::global()
                .record_cancel_requested(lifecycle::ResourceClass::BlockingJob);
            lifecycle::Registry::global()
                .record_cancel_completed(lifecycle::ResourceClass::BlockingJob);
        }
        drop(queue);
        drop(removed_item);
        removed
    }

    #[cfg(test)]
    fn submit(self: &Arc<Self>, job: BlockingJob) -> Result<(), DispatchError> {
        self.enqueue(job).map(drop)
    }

    fn enqueue(self: &Arc<Self>, job: BlockingJob) -> Result<u64, DispatchError> {
        self.enqueue_with_priority(WritePriority::Ordinary, job)
    }

    fn enqueue_with_priority(
        self: &Arc<Self>,
        priority: WritePriority,
        job: BlockingJob,
    ) -> Result<u64, DispatchError> {
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        let session_reserve = self.queue_reserve(WritePriority::Session);
        let decision_reserve = self.queue_reserve(WritePriority::Decision);
        let reserve = self.queue_reserve(priority);
        let shared_used = queue.jobs[WritePriority::Ordinary as usize].len()
            + queue.jobs[WritePriority::Session as usize]
                .len()
                .saturating_sub(session_reserve)
            + queue.jobs[WritePriority::Decision as usize]
                .len()
                .saturating_sub(decision_reserve);
        if queue.jobs[priority as usize].len() >= reserve && shared_used >= self.capacity {
            if self.rejecting_since_ms.load(Ordering::Relaxed) == 0 {
                self.rejecting_since_ms
                    .store(self.mark(now), Ordering::Release);
            }
            return Err(DispatchError::Full);
        }
        let id = queue.next;
        queue.next = id.checked_add(1).ok_or(DispatchError::Closed)?;
        let guard = lifecycle::ResourceGuard::new(lifecycle::ResourceClass::BlockingJob, 0);
        let tracked: BlockingJob = Box::new(move || {
            let _guard = guard;
            job();
        });
        queue.jobs[priority as usize].insert(id, (now, tracked));
        self.publish_oldest(&queue);
        let eligible_idle: usize = queue.idle[..=(priority as usize)].iter().sum();
        let wake = |queue: &BlockingQueue| {
            if eligible_idle == 0 {
                return;
            }
            if queue.idle[BlockingWorkerTier::Session as usize] > 0
                || queue.idle[BlockingWorkerTier::Decision as usize] > 0
            {
                self.ready.notify_all();
            } else {
                self.ready.notify_one();
            }
        };
        if queue.has_idle_capacity(priority) {
            wake(&queue);
            return Ok(id);
        }
        let spawn_tier = if queue.threads[BlockingWorkerTier::General as usize] < self.limit {
            Some(BlockingWorkerTier::General)
        } else {
            match priority {
                WritePriority::Ordinary => None,
                WritePriority::Session
                    if queue.threads[BlockingWorkerTier::Session as usize]
                        < self.worker_reserve(BlockingWorkerTier::Session) =>
                {
                    Some(BlockingWorkerTier::Session)
                }
                WritePriority::Decision
                    if queue.threads[BlockingWorkerTier::Decision as usize]
                        < self.worker_reserve(BlockingWorkerTier::Decision) =>
                {
                    Some(BlockingWorkerTier::Decision)
                }
                _ => None,
            }
        };
        let Some(tier) = spawn_tier else {
            wake(&queue);
            return Ok(id);
        };
        queue.threads[tier as usize] += 1;
        drop(queue);
        let pool = self.clone();
        let name = match &self.read_workers {
            Some(next) => format!(
                "ycoding-read-blocking-{}",
                next.fetch_add(1, Ordering::Relaxed)
            ),
            None => self.worker_name.into(),
        };
        match thread::Builder::new()
            .name(name)
            .spawn(move || pool.work(tier))
        {
            Ok(_) => Ok(id),
            Err(_) => {
                let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
                queue.threads[tier as usize] -= 1;
                let has_eligible_worker: usize = queue.threads[..=(priority as usize)].iter().sum();
                if has_eligible_worker > 0 {
                    if queue.idle[..=(priority as usize)].iter().sum::<usize>() > 0 {
                        self.ready.notify_all();
                    }
                    return Ok(id);
                }
                let abandoned = if queue.total_threads() == 0 {
                    std::mem::take(&mut queue.jobs)
                } else {
                    let mut dropped: [BTreeMap<u64, (Instant, BlockingJob)>; 3] =
                        Default::default();
                    if let Some(item) = queue.jobs[priority as usize].remove(&id) {
                        dropped[priority as usize].insert(id, item);
                    }
                    dropped
                };
                self.publish_oldest(&queue);
                drop(queue);
                drop(abandoned);
                Err(DispatchError::Closed)
            }
        }
    }

    fn work(&self, tier: BlockingWorkerTier) {
        let mut queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
        let mut idle_since = Instant::now();
        loop {
            if let Some((queued, job)) = queue.pop(tier) {
                self.progress_ms
                    .fetch_max(self.mark(Instant::now()), Ordering::Release);
                self.publish_oldest(&queue);
                drop(queue);
                ycoding_store::analytics::operations::record(
                    ycoding_store::analytics::operations::Metric::BlockingQueueWaitMicros,
                    queued.elapsed().as_micros().min(u64::MAX as u128) as u64,
                    ycoding_store::analytics::operations::Outcome::Ok,
                );
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
                    tracing::error!(worker = self.worker_name, "blocking job cleanup panicked");
                }
                self.progress_ms
                    .fetch_max(self.mark(Instant::now()), Ordering::Release);
                queue = self.queue.lock().unwrap_or_else(|error| error.into_inner());
                self.rejecting_since_ms.store(0, Ordering::Release);
                idle_since = Instant::now();
                continue;
            }
            let remaining = BLOCKING_KEEP_ALIVE.saturating_sub(idle_since.elapsed());
            if remaining.is_zero() {
                queue.threads[tier as usize] -= 1;
                return;
            }
            queue.idle[tier as usize] += 1;
            let (next, wait) = self
                .ready
                .wait_timeout(queue, remaining)
                .unwrap_or_else(|error| error.into_inner());
            queue = next;
            queue.idle[tier as usize] -= 1;
            if (wait.timed_out() || idle_since.elapsed() >= BLOCKING_KEEP_ALIVE)
                && !queue.has_eligible(tier)
            {
                queue.threads[tier as usize] -= 1;
                return;
            }
        }
    }
}

fn elapsed_ms(epoch: Instant) -> u64 {
    elapsed_ms_at(epoch, Instant::now())
}

fn elapsed_ms_at(epoch: Instant, at: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(epoch).as_millis()).unwrap_or(u64::MAX - 1)
}

pub fn try_spawn_blocking<F, T>(f: F) -> Result<TaskHandle<T>, DispatchError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    submit_blocking(
        if COMPOSING.get() {
            &COMPOSITION_BLOCKING
        } else {
            &BLOCKING
        },
        f,
    )
}

pub fn try_spawn_read_blocking<F, T>(f: F) -> Result<TaskHandle<T>, DispatchError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    submit_blocking_with_priority(&READ_BLOCKING, WritePriority::Ordinary, f)
}

fn submit_blocking<F, T>(pool: &Arc<BlockingPool>, f: F) -> Result<TaskHandle<T>, DispatchError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    submit_blocking_with_priority(pool, WritePriority::current(), f)
}

fn submit_blocking_with_priority<F, T>(
    pool: &Arc<BlockingPool>,
    priority: WritePriority,
    f: F,
) -> Result<TaskHandle<T>, DispatchError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let (result_tx, result_rx) = oneshot::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let job: BlockingJob = Box::new({
        let cancelled = cancelled.clone();
        let finished = finished.clone();
        move || {
            let outcome = if cancelled.load(Ordering::Acquire) {
                Err(TaskError::Cancelled)
            } else {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || priority.enter(f)))
                    .map_err(|_| TaskError::Panicked)
            };
            finished.store(true, Ordering::Release);
            let _ = result_tx.send(outcome);
        }
    });
    let id = pool.enqueue_with_priority(priority, job)?;
    Ok(TaskHandle {
        kind: HandleKind::Remote {
            result: result_rx,
            cancel: Some(Cancellation::Queued(Arc::downgrade(pool), id)),
            cancelled,
            finished,
        },
    })
}

pub fn spawn_blocking<F, T>(f: F) -> TaskHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    try_spawn_blocking(f).unwrap_or_else(TaskHandle::from_dispatch_error)
}

pub fn spawn_outside_composition<F, T>(f: F) -> TaskHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    submit_blocking(&BLOCKING, f).unwrap_or_else(TaskHandle::from_dispatch_error)
}

pub fn spawn_read_blocking<F, T>(f: F) -> TaskHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    try_spawn_read_blocking(f).unwrap_or_else(TaskHandle::from_dispatch_error)
}

pub struct JoinSet<T> {
    tasks: FuturesUnordered<TaskHandle<T>>,
}

impl<T> Default for JoinSet<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> JoinSet<T> {
    pub fn new() -> Self {
        Self {
            tasks: FuturesUnordered::new(),
        }
    }

    pub fn spawn<F>(&mut self, future: F)
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        self.tasks.push(spawn(future));
    }

    pub fn try_spawn<F>(&mut self, future: F) -> Result<(), DispatchError>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        self.tasks.push(try_spawn(future)?);
        Ok(())
    }

    pub fn spawn_local<F>(&mut self, future: F)
    where
        F: Future<Output = T> + 'static,
    {
        self.tasks.push(spawn_local(future));
    }

    pub fn spawn_pinned<F>(&mut self, session_id: &str, future: F)
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        self.tasks.push(spawn_pinned(session_id, future));
    }

    pub fn try_spawn_pinned<F>(&mut self, session_id: &str, future: F) -> Result<(), DispatchError>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        self.tasks.push(try_spawn_pinned(session_id, future)?);
        Ok(())
    }

    pub fn push(&mut self, handle: TaskHandle<T>) {
        self.tasks.push(handle);
    }

    pub async fn join_next(&mut self) -> Option<Result<T, TaskError>> {
        self.tasks.next().await
    }

    pub fn try_join_next(&mut self) -> Option<Result<T, TaskError>> {
        let waker = futures_util::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        match Pin::new(&mut self.tasks).poll_next(&mut cx) {
            Poll::Ready(item) => item,
            Poll::Pending => None,
        }
    }

    pub fn abort_all(&mut self) {
        let tasks = std::mem::take(&mut self.tasks);
        self.tasks = tasks
            .into_iter()
            .map(|mut handle| {
                handle.abort();
                handle
            })
            .collect();
    }

    pub async fn shutdown(&mut self) {
        self.abort_all();
        while self.join_next().await.is_some() {}
    }

    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }
}

struct CancelState {
    cancelled: AtomicBool,
    waiters: WaitQueue,
    children: Mutex<Vec<Weak<CancelState>>>,
    _lifecycle: lifecycle::ResourceGuard,
}

impl CancelState {
    fn new(cancelled: bool) -> Arc<Self> {
        let waiters = WaitQueue::new();
        if cancelled {
            waiters.close();
        }
        Arc::new(Self {
            cancelled: AtomicBool::new(cancelled),
            waiters,
            children: Mutex::new(Vec::new()),
            _lifecycle: lifecycle::ResourceGuard::new(
                lifecycle::ResourceClass::CancellationScope,
                0,
            ),
        })
    }

    fn cancel(&self) {
        if self.cancelled.swap(true, Ordering::AcqRel) {
            return;
        }
        lifecycle::Registry::global()
            .record_cancel_requested(lifecycle::ResourceClass::CancellationScope);
        self.waiters.close();
        let children = std::mem::take(
            &mut *self
                .children
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        for child in children {
            if let Some(child) = child.upgrade() {
                child.cancel();
            }
        }
        lifecycle::Registry::global()
            .record_cancel_completed(lifecycle::ResourceClass::CancellationScope);
    }
}

#[derive(Clone)]
pub struct CancellationToken {
    state: Arc<CancelState>,
}

impl fmt::Debug for CancellationToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CancellationToken")
            .field("is_cancelled", &self.is_cancelled())
            .finish()
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancellationToken {
    pub fn new() -> Self {
        Self {
            state: CancelState::new(false),
        }
    }

    pub fn cancel(&self) {
        self.state.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::Acquire)
    }

    pub fn cancelled(&self) -> impl Future<Output = ()> + Send + 'static {
        let state = self.state.clone();
        async move {
            if state.cancelled.load(Ordering::Acquire) {
                return;
            }
            let _ = state.waiters.wait().await;
        }
    }

    pub fn child_token(&self) -> Self {
        if self.is_cancelled() {
            return Self {
                state: CancelState::new(true),
            };
        }
        let child = CancelState::new(false);
        {
            let mut children = self
                .state
                .children
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            children.retain(|entry| entry.strong_count() > 0);
            children.push(Arc::downgrade(&child));
        }
        if self.is_cancelled() {
            child.cancel();
        }
        Self { state: child }
    }

    pub fn drop_guard(self) -> DropGuard {
        DropGuard { token: Some(self) }
    }
}

pub struct DropGuard {
    token: Option<CancellationToken>,
}

impl DropGuard {
    pub fn disarm(mut self) -> CancellationToken {
        self.token.take().expect("drop guard already disarmed")
    }
}

impl Drop for DropGuard {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            token.cancel();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Elapsed;

impl fmt::Display for Elapsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("deadline has elapsed")
    }
}

impl std::error::Error for Elapsed {}

impl From<Elapsed> for io::Error {
    fn from(_: Elapsed) -> Self {
        io::Error::new(io::ErrorKind::TimedOut, "deadline has elapsed")
    }
}

pub async fn sleep(duration: Duration) {
    let _ = compio::runtime::spawn(compio::time::sleep(duration)).await;
}

pub async fn sleep_local(duration: Duration) {
    compio::time::sleep(duration).await;
}

pub async fn sleep_until(deadline: Instant) {
    let _ = compio::runtime::spawn(compio::time::sleep_until(deadline)).await;
}

pub async fn timeout<F: Future>(duration: Duration, future: F) -> Result<F::Output, Elapsed> {
    let future = pin!(future);
    let timer = pin!(sleep(duration));
    match select(future, timer).await {
        Either::Left((output, _)) => Ok(output),
        Either::Right(((), _)) => Err(Elapsed),
    }
}

pub async fn timeout_local<F: Future>(duration: Duration, future: F) -> Result<F::Output, Elapsed> {
    let future = pin!(future);
    let timer = pin!(sleep_local(duration));
    match select(future, timer).await {
        Either::Left((output, _)) => Ok(output),
        Either::Right(((), _)) => Err(Elapsed),
    }
}

pub async fn timeout_at<F: Future>(deadline: Instant, future: F) -> Result<F::Output, Elapsed> {
    let future = pin!(future);
    let timer = pin!(sleep_until(deadline));
    match select(future, timer).await {
        Either::Left((output, _)) => Ok(output),
        Either::Right(((), _)) => Err(Elapsed),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MissedTickBehavior {
    Burst,
    Delay,
    Skip,
}

pub struct Interval {
    period: Duration,
    next: Instant,
    behavior: MissedTickBehavior,
}

impl Interval {
    pub fn set_missed_tick_behavior(&mut self, behavior: MissedTickBehavior) {
        self.behavior = behavior;
    }

    pub fn reset(&mut self) {
        self.next = Instant::now() + self.period;
    }

    pub async fn tick(&mut self) -> Instant {
        let now = Instant::now();
        if self.next > now {
            sleep_until(self.next).await;
        }
        let fired = Instant::now();
        self.next = match self.behavior {
            MissedTickBehavior::Burst => self.next + self.period,
            MissedTickBehavior::Delay => fired + self.period,
            MissedTickBehavior::Skip => {
                if self.period.is_zero() {
                    fired
                } else {
                    let mut next = self.next + self.period;
                    while next <= fired {
                        next += self.period;
                    }
                    next
                }
            }
        };
        fired
    }
}

pub fn interval(period: Duration) -> Interval {
    interval_at(Instant::now(), period)
}

pub fn interval_at(start: Instant, period: Duration) -> Interval {
    Interval {
        period,
        next: start,
        behavior: MissedTickBehavior::Burst,
    }
}

pub async fn yield_now() {
    struct YieldNow(bool);
    impl Future for YieldNow {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if self.0 {
                Poll::Ready(())
            } else {
                self.0 = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }
    YieldNow(false).await;
}

pub mod fs {
    use super::*;

    pub async fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        let path = path.as_ref().to_path_buf();
        compio::runtime::spawn(async move {
            if compio::fs::metadata(&path)
                .await
                .is_ok_and(|meta| !meta.is_file())
            {
                return spawn_blocking(move || std::fs::read(&path))
                    .await
                    .map_err(io::Error::other)?;
            }
            compio::fs::read(&path).await
        })
        .await
        .map_err(io::Error::from)?
    }

    pub async fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
        let bytes = read(path).await?;
        String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub async fn write_owned<B: compio::buf::IoBuf + Send + 'static>(
        path: impl AsRef<Path>,
        contents: B,
    ) -> io::Result<()> {
        let path = path.as_ref().to_path_buf();
        compio::runtime::spawn(async move { compio::fs::write(&path, contents).await.0 })
            .await
            .map_err(io::Error::from)?
    }

    pub async fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
        write_owned(path, contents.as_ref().to_vec()).await
    }

    pub async fn create_dir(path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref().to_path_buf();
        compio::runtime::spawn(async move { compio::fs::create_dir(&path).await })
            .await
            .map_err(io::Error::from)?
    }

    pub async fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref().to_path_buf();
        compio::runtime::spawn(async move { compio::fs::create_dir_all(&path).await })
            .await
            .map_err(io::Error::from)?
    }

    pub async fn remove_file(path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref().to_path_buf();
        compio::runtime::spawn(async move { compio::fs::remove_file(&path).await })
            .await
            .map_err(io::Error::from)?
    }

    pub async fn remove_dir(path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref().to_path_buf();
        compio::runtime::spawn(async move { compio::fs::remove_dir(&path).await })
            .await
            .map_err(io::Error::from)?
    }

    pub async fn remove_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref().to_path_buf();
        spawn_blocking(move || std::fs::remove_dir_all(&path))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        let from = from.as_ref().to_path_buf();
        let to = to.as_ref().to_path_buf();
        compio::runtime::spawn(async move { compio::fs::rename(&from, &to).await })
            .await
            .map_err(io::Error::from)?
    }

    pub async fn copy(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<u64> {
        let from = from.as_ref().to_path_buf();
        let to = to.as_ref().to_path_buf();
        spawn_blocking(move || std::fs::copy(&from, &to))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn stat(path: impl AsRef<Path>) -> io::Result<compio::fs::Metadata> {
        let path = path.as_ref().to_path_buf();
        compio::runtime::spawn(async move { compio::fs::metadata(&path).await })
            .await
            .map_err(io::Error::from)?
    }

    pub async fn symlink_stat(path: impl AsRef<Path>) -> io::Result<compio::fs::Metadata> {
        let path = path.as_ref().to_path_buf();
        compio::runtime::spawn(async move { compio::fs::symlink_metadata(&path).await })
            .await
            .map_err(io::Error::from)?
    }

    pub async fn metadata(path: impl AsRef<Path>) -> io::Result<std::fs::Metadata> {
        let path = path.as_ref().to_path_buf();
        spawn_blocking(move || std::fs::metadata(&path))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn symlink_metadata(path: impl AsRef<Path>) -> io::Result<std::fs::Metadata> {
        let path = path.as_ref().to_path_buf();
        spawn_blocking(move || std::fs::symlink_metadata(&path))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn try_exists(path: impl AsRef<Path>) -> io::Result<bool> {
        let path = path.as_ref().to_path_buf();
        spawn_blocking(move || path.try_exists())
            .await
            .map_err(io::Error::other)?
    }

    pub async fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
        let path = path.as_ref().to_path_buf();
        spawn_blocking(move || std::fs::canonicalize(&path))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn set_permissions(
        path: impl AsRef<Path>,
        perm: std::fs::Permissions,
    ) -> io::Result<()> {
        let path = path.as_ref().to_path_buf();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = perm.mode();
            if compio::runtime::Runtime::try_current().is_some() {
                return compio::runtime::spawn(async move {
                    let compio_perm = compio::fs::Permissions::from_mode(mode);
                    compio::fs::set_permissions(&path, compio_perm).await
                })
                .await
                .map_err(io::Error::from)?;
            }
        }
        spawn_blocking(move || std::fs::set_permissions(&path, perm))
            .await
            .map_err(io::Error::other)?
    }

    pub async fn read_dir_entries(path: impl AsRef<Path>) -> io::Result<Vec<std::fs::DirEntry>> {
        let path = path.as_ref().to_path_buf();
        spawn_blocking(move || std::fs::read_dir(&path)?.collect::<io::Result<Vec<_>>>())
            .await
            .map_err(io::Error::other)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::ThreadId;

    #[compio::test]
    async fn join_set_abort_all_settles_pending_local_tasks() {
        let mut tasks = JoinSet::new();
        tasks.spawn_local(std::future::pending::<()>());
        assert!(tasks.try_join_next().is_none());
        tasks.abort_all();
        let joined = timeout(Duration::from_secs(1), async {
            let mut results = Vec::new();
            while let Some(result) = tasks.join_next().await {
                results.push(result);
            }
            results
        })
        .await
        .expect("aborted tasks must settle instead of waiting forever");
        assert!(matches!(joined.as_slice(), [Err(TaskError::Cancelled)]));
    }

    #[compio::test]
    async fn core_pool_pins_sessions_deterministically_and_runs_different_sessions_concurrently() {
        let pool = CorePool::new(4).unwrap();
        let session_a = "ses_alpha_pin_test";
        let expected_core = pool.core_for_session(session_a);

        let mut observed_threads: Vec<(usize, ThreadId)> = Vec::new();
        for _ in 0..8 {
            let pair = pool
                .spawn_for_session(session_a, async move {
                    (CorePool::current_core_id().unwrap(), thread::current().id())
                })
                .await
                .unwrap();
            observed_threads.push(pair);
        }
        assert!(
            observed_threads
                .iter()
                .all(|(core, _)| *core == expected_core)
        );
        let first_tid = observed_threads[0].1;
        assert!(observed_threads.iter().all(|(_, tid)| *tid == first_tid));

        let mut other_id = String::new();
        for i in 0..100 {
            let candidate = format!("ses_other_{i}");
            if pool.core_for_session(&candidate) != expected_core {
                other_id = candidate;
                break;
            }
        }
        assert!(!other_id.is_empty());

        let (tx_a, rx_a) = oneshot::channel();
        let (tx_b, rx_b) = oneshot::channel();
        let ha = pool.spawn_for_session(session_a, async move {
            let _ = tx_a.send(CorePool::current_core_id().unwrap());
            rx_b.await.unwrap()
        });
        let hb = pool.spawn_for_session(&other_id, async move {
            let core_a = rx_a.await.unwrap();
            let core_b = CorePool::current_core_id().unwrap();
            let _ = tx_b.send(core_b);
            (core_a, core_b)
        });
        let (core_a, core_b) = hb.await.unwrap();
        assert_eq!(ha.await.unwrap(), core_b);
        assert_ne!(core_a, core_b);
        pool.shutdown();
    }

    #[compio::test]
    async fn cancellation_token_propagates_to_children_and_wakes_waiters() {
        let parent = CancellationToken::new();
        let child = parent.child_token();
        let waited = spawn({
            let child = child.clone();
            async move {
                child.cancelled().await;
                true
            }
        });
        assert!(!parent.is_cancelled());
        assert!(!child.is_cancelled());
        parent.cancel();
        assert!(parent.is_cancelled());
        assert!(child.is_cancelled());
        assert!(waited.await.unwrap());
        let late_child = parent.child_token();
        assert!(late_child.is_cancelled());
        late_child.cancelled().await;
    }

    #[compio::test]
    async fn pre_dispatch_cancellation_prevents_future_execution() {
        let pool = CorePool::new(1).unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = pool.spawn_on_core(0, async move {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        started_rx.recv().unwrap();

        let executed = Arc::new(AtomicBool::new(false));
        let executed_flag = executed.clone();
        let mut cancelled = pool.spawn_on_core_local(0, move || {
            executed_flag.store(true, Ordering::SeqCst);
            async { 42usize }
        });
        cancelled.abort();

        release_tx.send(()).unwrap();
        blocker.await.unwrap();
        assert_eq!(cancelled.await, Err(TaskError::Cancelled));
        assert!(!executed.load(Ordering::SeqCst));
        pool.shutdown();
    }

    #[compio::test]
    async fn critical_write_scheduler_bounds_bursts_and_drains_each_fifo() {
        let lane = |start| {
            let (tx, rx) = async_channel::bounded(10);
            for value in start..start + 10 {
                tx.try_send(value).unwrap();
            }
            rx
        };
        let order = scheduled_jobs(lane(0), lane(10), lane(20))
            .collect::<Vec<_>>()
            .await;
        assert_eq!(&order[..9], &[0, 1, 2, 3, 10, 4, 5, 6, 20]);
        for start in [0, 10, 20] {
            assert!(
                order
                    .iter()
                    .copied()
                    .filter(|n| (start..start + 10).contains(n))
                    .eq(start..start + 10)
            );
        }
    }

    #[compio::test]
    async fn critical_write_admission_survives_full_ordinary_core() {
        let pool = CorePool::new_with_capacity(1, 1).unwrap();
        let (release, blocker) = wedge_core(&pool, 0);
        let ordinary = pool.spawn_on_core(0, async { 1 });
        let session = pool
            .spawn_write_bounded(0, WritePriority::Session, async { 2 })
            .now_or_never();
        let decision = pool
            .spawn_write_bounded(0, WritePriority::Decision, async { 3 })
            .now_or_never();
        let overflow = pool
            .spawn_write_bounded(0, WritePriority::Decision, async { 4 })
            .now_or_never();
        release.send(()).unwrap();
        blocker.await.unwrap();
        assert!(
            session.is_some() && decision.is_some(),
            "critical writes waiting behind ordinary work"
        );
        assert!(overflow.is_none());
        assert_eq!(ordinary.await, Ok(1));
        assert_eq!(session.unwrap().await, Ok(2));
        assert_eq!(decision.unwrap().await, Ok(3));
        pool.shutdown();
    }

    #[compio::test]
    async fn critical_write_blocking_propagates_priority_to_store_and_excludes_spawns() {
        let store = ycoding_store::Store::disposable(
            ycoding_store::Options {
                queue_capacity: 1,
                ..ycoding_store::Options::core()
            },
            ycoding_store::Catalog::new(1, &[]),
            ycoding_store::Metadata::new([9; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = client
            .submit(move |_| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                Ok(())
            })
            .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let ordinary = client.submit(|_| Ok(())).unwrap();
        assert!(matches!(
            client.submit(|_| Ok(())),
            Err(ycoding_store::Error::QueueFull)
        ));

        let pool = CorePool::new(1).unwrap();
        let session_client = client.clone();
        let session_receipt = pool
            .spawn_write_bounded(0, WritePriority::Session, async move {
                spawn_blocking(move || session_client.submit(|_| Ok(())))
                    .await
                    .unwrap()
            })
            .await
            .await
            .unwrap();

        let decision_client = client.clone();
        let read_client = client.clone();
        let bg_pool = pool.clone();
        let bg_client = client.clone();
        let (decision_receipt, read_result, bg_result) = pool
            .spawn_write_bounded(0, WritePriority::Decision, async move {
                let decision = spawn_blocking(move || decision_client.submit(|_| Ok(())))
                    .await
                    .unwrap();
                let read = spawn_read_blocking(move || read_client.submit(|_| Ok(())))
                    .await
                    .unwrap();
                let background = bg_pool
                    .spawn_on_core(0, async move { bg_client.submit(|_| Ok(())) })
                    .await
                    .unwrap();
                (decision, read, background)
            })
            .await
            .await
            .unwrap();

        release_tx.send(()).unwrap();
        blocker.wait().unwrap();
        ordinary.wait().unwrap();
        assert!(
            session_receipt.is_ok(),
            "Session write inside spawn_blocking must use Session store reserve"
        );
        assert!(
            decision_receipt.is_ok(),
            "Decision write inside spawn_blocking must use Decision store reserve"
        );
        session_receipt.unwrap().wait().unwrap();
        decision_receipt.unwrap().wait().unwrap();
        assert!(
            matches!(read_result, Err(ycoding_store::Error::QueueFull)),
            "read_blocking must not inherit critical write priority"
        );
        assert!(
            matches!(bg_result, Err(ycoding_store::Error::QueueFull)),
            "ordinary spawned core tasks must not inherit critical write priority"
        );
        pool.shutdown();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn critical_write_blocking_pool_reserves_capacity_and_workers_under_pressure() {
        let pool = BlockingPool::new(1, 2);
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let wedged = submit_blocking(&pool, move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        })
        .unwrap();
        timeout(Duration::from_secs(2), entered_rx)
            .await
            .unwrap()
            .unwrap();
        let queued_1 = submit_blocking(&pool, || 1usize).unwrap();
        let queued_2 = submit_blocking(&pool, || 2usize).unwrap();
        assert_eq!(
            submit_blocking(&pool, || 3usize).unwrap_err(),
            DispatchError::Full
        );

        let session_job = with_write_priority(WritePriority::Session, async {
            submit_blocking(&pool, || 10usize)
        })
        .await;
        let decision_job = with_write_priority(WritePriority::Decision, async {
            submit_blocking(&pool, || 20usize)
        })
        .await;

        assert!(
            session_job.is_ok(),
            "Session blocking work must be admitted when ordinary queue is full"
        );
        assert!(
            decision_job.is_ok(),
            "Decision blocking work must be admitted when ordinary queue is full"
        );
        assert_eq!(
            timeout(Duration::from_secs(2), session_job.unwrap()).await,
            Ok(Ok(10))
        );
        assert_eq!(
            timeout(Duration::from_secs(2), decision_job.unwrap()).await,
            Ok(Ok(20))
        );

        release_tx.send(()).unwrap();
        wedged.await.unwrap();
        assert_eq!(queued_1.await, Ok(1));
        assert_eq!(queued_2.await, Ok(2));
    }

    #[compio::test]
    async fn critical_write_blocking_pool_caps_reserves_isolates_workers_and_resets_after_panic() {
        let pool = BlockingPool::new(1, 2);
        let (ord_entered_tx, ord_entered_rx) = oneshot::channel();
        let (ord_release_tx, ord_release_rx) = std::sync::mpsc::channel::<()>();
        let wedged_ordinary = submit_blocking(&pool, move || {
            let _ = ord_entered_tx.send(());
            let _ = ord_release_rx.recv();
        })
        .unwrap();
        timeout(Duration::from_secs(2), ord_entered_rx)
            .await
            .unwrap()
            .unwrap();
        let ord_ran = Arc::new(AtomicBool::new(false));
        let ord_ran_flag = ord_ran.clone();
        let queued_ord_1 = submit_blocking(&pool, move || {
            ord_ran_flag.store(true, Ordering::SeqCst);
            1usize
        })
        .unwrap();
        let queued_ord_2 = submit_blocking(&pool, || 2usize).unwrap();
        assert_eq!(
            submit_blocking(&pool, || 3usize).unwrap_err(),
            DispatchError::Full
        );

        let (ses_entered_tx, ses_entered_rx) = oneshot::channel();
        let (ses_release_tx, ses_release_rx) = std::sync::mpsc::channel::<()>();
        let wedged_session = WritePriority::Session
            .enter(|| {
                submit_blocking(&pool, move || {
                    let _ = ses_entered_tx.send(());
                    let _ = ses_release_rx.recv();
                })
            })
            .unwrap();
        timeout(Duration::from_secs(2), ses_entered_rx)
            .await
            .unwrap()
            .unwrap();
        let queued_ses_1 = WritePriority::Session
            .enter(|| submit_blocking(&pool, || 11usize))
            .unwrap();
        let mut queued_ses_2 = WritePriority::Session
            .enter(|| submit_blocking(&pool, || 12usize))
            .unwrap();
        assert_eq!(
            WritePriority::Session.enter(|| submit_blocking(&pool, || 13usize).unwrap_err()),
            DispatchError::Full
        );
        queued_ses_2.abort();
        let replacement_ses = WritePriority::Session
            .enter(|| submit_blocking(&pool, || 14usize))
            .unwrap();
        assert_eq!(
            WritePriority::Session.enter(|| submit_blocking(&pool, || 15usize).unwrap_err()),
            DispatchError::Full
        );

        let (dec_entered_tx, dec_entered_rx) = oneshot::channel();
        let (dec_release_tx, dec_release_rx) = std::sync::mpsc::channel::<()>();
        let wedged_decision = WritePriority::Decision
            .enter(|| {
                submit_blocking(&pool, move || {
                    let _ = dec_entered_tx.send(());
                    let _ = dec_release_rx.recv();
                })
            })
            .unwrap();
        timeout(Duration::from_secs(2), dec_entered_rx)
            .await
            .unwrap()
            .unwrap();
        let queued_dec_1 = WritePriority::Decision
            .enter(|| submit_blocking(&pool, || -> usize { panic!("decision panic") }))
            .unwrap();
        let queued_dec_2 = WritePriority::Decision
            .enter(|| submit_blocking(&pool, || 22usize))
            .unwrap();
        assert_eq!(
            WritePriority::Decision.enter(|| submit_blocking(&pool, || 23usize).unwrap_err()),
            DispatchError::Full
        );
        assert!(
            !ord_ran.load(Ordering::SeqCst),
            "reserve workers must not run queued ordinary jobs"
        );

        dec_release_tx.send(()).unwrap();
        wedged_decision.await.unwrap();
        assert_eq!(queued_dec_1.await, Err(TaskError::Panicked));
        assert_eq!(queued_dec_2.await, Ok(22));
        assert!(
            !ord_ran.load(Ordering::SeqCst),
            "idle decision reserve worker must not drain queued ordinary jobs"
        );

        ses_release_tx.send(()).unwrap();
        wedged_session.await.unwrap();
        assert_eq!(queued_ses_1.await, Ok(11));
        assert_eq!(replacement_ses.await, Ok(14));
        assert!(
            !ord_ran.load(Ordering::SeqCst),
            "idle session reserve worker must not drain queued ordinary jobs"
        );

        ord_release_tx.send(()).unwrap();
        wedged_ordinary.await.unwrap();
        assert_eq!(queued_ord_1.await, Ok(1));
        assert_eq!(queued_ord_2.await, Ok(2));

        let panic_pool = BlockingPool::new(1, 4);
        let panicked = WritePriority::Decision
            .enter(|| submit_blocking(&panic_pool, || -> () { panic!("reset priority") }))
            .unwrap();
        assert_eq!(panicked.await, Err(TaskError::Panicked));
        let observed = submit_blocking(&panic_pool, WritePriority::current)
            .unwrap()
            .await
            .unwrap();
        assert_eq!(observed, WritePriority::Ordinary);
    }

    #[test]
    fn blocking_queue_scheduler_bounds_bursts_and_drains_each_priority_fifo() {
        let now = Instant::now();
        let mut queue = BlockingQueue {
            jobs: Default::default(),
            next: 0,
            threads: [1, 0, 0],
            idle: [0; 3],
            consecutive_decisions: 0,
            consecutive_priority: 0,
        };
        let order = Arc::new(Mutex::new(Vec::new()));
        for (priority, start) in [
            (WritePriority::Decision, 0usize),
            (WritePriority::Session, 10usize),
            (WritePriority::Ordinary, 20usize),
        ] {
            for value in start..start + 10 {
                let id = queue.next;
                queue.next += 1;
                let log = order.clone();
                queue.jobs[priority as usize].insert(
                    id,
                    (
                        now,
                        Box::new(move || {
                            log.lock().unwrap().push(value);
                        }),
                    ),
                );
            }
        }
        while let Some((_, job)) = queue.pop(BlockingWorkerTier::General) {
            job();
        }
        let drained = order.lock().unwrap().clone();
        assert_eq!(&drained[..9], &[0, 1, 2, 3, 10, 4, 5, 6, 20]);
        for start in [0, 10, 20] {
            assert!(
                drained
                    .iter()
                    .copied()
                    .filter(|n| (start..start + 10).contains(n))
                    .eq(start..start + 10)
            );
        }

        let mut capacity = BlockingQueue {
            jobs: Default::default(),
            next: 0,
            threads: [1, 1, 0],
            idle: [1, 0, 0],
            consecutive_decisions: 0,
            consecutive_priority: 0,
        };
        capacity.jobs[WritePriority::Ordinary as usize].insert(0, (now, Box::new(|| {})));
        capacity.jobs[WritePriority::Decision as usize].insert(1, (now, Box::new(|| {})));
        assert!(
            !capacity.has_idle_capacity(WritePriority::Decision),
            "one idle general worker cannot cover both ordinary and decision jobs"
        );
        capacity.idle = [0, 1, 0];
        assert!(
            capacity.has_idle_capacity(WritePriority::Decision),
            "idle session worker covers decision job without spawning a decision reserve worker"
        );
        capacity.jobs[WritePriority::Session as usize].insert(2, (now, Box::new(|| {})));
        assert!(
            !capacity.has_idle_capacity(WritePriority::Decision),
            "one idle session worker cannot cover both session and decision jobs"
        );
    }

    #[compio::test]
    async fn bounded_channel_saturation_rejects_and_bounded_waits() {
        let pool = CorePool::new_with_capacity(1, 2).unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = pool.spawn_on_core(0, async move {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        started_rx.recv().unwrap();

        let first = pool.spawn_on_core(0, async { 1usize });
        let second = pool.spawn_on_core(0, async { 2usize });
        let overflow = pool.spawn_on_core(0, async { 3usize });
        assert!(overflow.is_finished());
        assert_eq!(pool.diagnostics().rejected_jobs, 1);

        let bounded_pool = pool.clone();
        let bounded = spawn(async move {
            bounded_pool
                .spawn_on_core_bounded(0, async { 4usize })
                .await
                .await
        });
        yield_now().await;

        release_tx.send(()).unwrap();
        blocker.await.unwrap();
        assert_eq!(first.await, Ok(1));
        assert_eq!(second.await, Ok(2));
        assert_eq!(overflow.await, Err(TaskError::Overloaded));
        assert_eq!(bounded.await.unwrap(), Ok(4));
        assert_eq!(pool.diagnostics().queue_depths, vec![0]);
        pool.shutdown();
    }

    #[compio::test]
    async fn dispatch_error_distinguishes_overload_from_closed() {
        let pool = CorePool::new_with_capacity(1, 1).unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = pool.spawn_on_core(0, async move {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        started_rx.recv().unwrap();

        let queued = pool.try_spawn_on_core(0, async { 1usize }).unwrap();
        assert_eq!(
            pool.try_spawn_on_core(0, async { 2usize }).unwrap_err(),
            DispatchError::Full
        );
        let mut legacy = pool.spawn_on_core(0, async { 3usize });
        legacy.abort();
        let legacy_err = legacy.await.unwrap_err();
        assert_eq!(legacy_err, TaskError::Overloaded);
        assert!(legacy_err.is_overloaded());
        assert!(!legacy_err.is_cancelled());
        assert_eq!(pool.diagnostics().rejected_jobs, 2);

        release_tx.send(()).unwrap();
        blocker.await.unwrap();
        assert_eq!(queued.await, Ok(1));

        pool.shutdown();
        assert_eq!(
            pool.try_spawn_on_core(0, async { 4usize }).unwrap_err(),
            DispatchError::Closed
        );
        assert_eq!(
            pool.spawn_for_session_bounded("ses_closed", async { 5usize })
                .await
                .unwrap_err(),
            DispatchError::Closed
        );
        let closed_err = pool.spawn_on_core(0, async { 6usize }).await.unwrap_err();
        assert_eq!(closed_err, TaskError::Cancelled);
        assert!(closed_err.is_cancelled());
        assert!(!closed_err.is_overloaded());
    }

    #[compio::test]
    async fn round_robin_probes_sibling_cores_before_rejecting() {
        let pool = CorePool::new_with_capacity(2, 1).unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker0 = pool.spawn_on_core(0, async move {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        started_rx.recv().unwrap();
        let queued0 = pool.try_spawn_on_core(0, async { 10usize }).unwrap();

        for value in 0..4usize {
            let handle = pool
                .try_spawn_round_robin(async move { (CorePool::current_core_id().unwrap(), value) })
                .unwrap();
            assert_eq!(handle.await, Ok((1, value)));
        }
        assert_eq!(pool.diagnostics().rejected_jobs, 0);

        let (started1_tx, started1_rx) = std::sync::mpsc::channel();
        let (release1_tx, release1_rx) = std::sync::mpsc::channel();
        let blocker1 = pool.spawn_on_core(1, async move {
            let _ = started1_tx.send(());
            let _ = release1_rx.recv();
        });
        started1_rx.recv().unwrap();
        let queued1 = pool.try_spawn_on_core(1, async { 20usize }).unwrap();

        assert_eq!(
            pool.try_spawn_round_robin(async { 30usize }).unwrap_err(),
            DispatchError::Full
        );
        assert_eq!(pool.diagnostics().rejected_jobs, 1);

        release_tx.send(()).unwrap();
        release1_tx.send(()).unwrap();
        blocker0.await.unwrap();
        blocker1.await.unwrap();
        assert_eq!(queued0.await, Ok(10));
        assert_eq!(queued1.await, Ok(20));
        pool.shutdown();
    }

    #[compio::test]
    async fn http_client_singleton_reuse_and_tls_pruning_on_drop() {
        let default_a = HttpClient::default_client();
        let default_b = HttpClient::default_client();
        assert_eq!(default_a.id, DEFAULT_HTTP_CLIENT_ID);
        assert_eq!(default_b.id, DEFAULT_HTTP_CLIENT_ID);
        let _ = default_a.client().unwrap();
        let len_after_default = HTTP_CLIENTS.with(|clients| clients.borrow().len());
        let _ = default_b.client().unwrap();
        assert_eq!(
            HTTP_CLIENTS.with(|clients| clients.borrow().len()),
            len_after_default
        );

        let no_redir_a = HttpClient::no_redirect();
        let no_redir_b = HttpClient::no_redirect();
        assert_eq!(no_redir_a.id, NO_REDIRECT_HTTP_CLIENT_ID);
        assert_eq!(no_redir_b.id, NO_REDIRECT_HTTP_CLIENT_ID);
        let _ = no_redir_a.client().unwrap();
        let len_after_singletons = HTTP_CLIENTS.with(|clients| clients.borrow().len());
        let _ = no_redir_b.client().unwrap();
        assert_eq!(
            HTTP_CLIENTS.with(|clients| clients.borrow().len()),
            len_after_singletons
        );

        {
            let scoped = HttpClient::new(|| http_client_builder().use_rustls_default().build());
            let _ = scoped.client().unwrap();
            assert_eq!(
                HTTP_CLIENTS.with(|clients| clients.borrow().len()),
                len_after_singletons + 1
            );
        }

        let _ = default_a.client().unwrap();
        assert_eq!(
            HTTP_CLIENTS.with(|clients| clients.borrow().len()),
            len_after_singletons
        );
    }

    #[compio::test]
    async fn core_pool_driver_name_diagnostics_and_local_future() {
        let pool = CorePool::new(2).unwrap();
        let name = pool.driver_name();
        assert!(matches!(name, "io_uring" | "polling" | "iocp"));
        let diag = pool.diagnostics();
        assert_eq!(diag.cores, 2);
        assert_eq!(diag.driver_name, name);
        assert_eq!(diag.queue_depths.len(), 2);
        assert_eq!(diag.rejected_jobs, 0);

        let value = pool
            .spawn_on_core_local(1, || {
                let local = std::rc::Rc::new(7usize);
                async move {
                    sleep_local(Duration::from_millis(1)).await;
                    *local
                }
            })
            .await
            .unwrap();
        assert_eq!(value, 7);
        pool.shutdown();
    }

    #[test]
    fn worker_lifecycle_reactor_defaults_share_a_budget_without_serializing_either_lane() {
        let writes = CorePool::default_cores();
        let reads = ReadPool::default_cores();
        assert!(writes >= 2 && reads >= 2);
        assert!(
            writes + reads <= available_parallelism().clamp(4, 6),
            "{writes} write and {reads} read reactors"
        );
    }

    #[test]
    fn stream_performance_blocking_admission_scales_with_available_cores() {
        assert!((32..=available_parallelism().saturating_mul(4).max(32)).contains(&BLOCKING.limit));
        assert!(BLOCKING.limit >= READ_BLOCKING.limit);
        assert!(BLOCKING.limit <= BLOCKING_THREAD_LIMIT);
    }

    #[test]
    fn blocking_saturation_never_stalls_the_dispatching_core() {
        let pool = CorePool::new(2).unwrap();
        let held = 96usize;
        let (release_tx, release_rx) = async_channel::unbounded::<()>();
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let saturating = pool.spawn_on_core(0, async move {
            let handles = (0..held)
                .map(|_| {
                    let release = release_rx.clone();
                    let started = started_tx.clone();
                    spawn_blocking(move || {
                        let _ = started.send(());
                        release.recv_blocking().is_ok()
                    })
                })
                .collect::<Vec<_>>();
            let mut released = 0usize;
            for handle in handles {
                released += usize::from(handle.await == Ok(true));
            }
            released
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut started = 0usize;
        while started < 32 && Instant::now() < deadline {
            if started_rx.recv_timeout(Duration::from_millis(50)).is_ok() {
                started += 1;
            }
        }
        let runtime = compio::runtime::Runtime::new().unwrap();
        let probe = runtime.block_on(timeout(
            Duration::from_secs(5),
            pool.spawn_on_core(0, async { CorePool::current_core_id() }),
        ));
        if probe.is_err() {
            std::mem::forget(pool);
            panic!("core 0 stopped polling while {started} blocking jobs held the shared pool");
        }
        assert_eq!(probe.unwrap(), Ok(Some(0)));
        let released = runtime.block_on(timeout(Duration::from_secs(10), async {
            let release = pool.spawn_on_core(0, async move {
                for _ in 0..held {
                    release_tx.send(()).await.unwrap();
                }
            });
            release.await.unwrap();
            saturating.await
        }));
        assert_eq!(released, Ok(Ok(held)));
        pool.shutdown();
    }

    #[test]
    fn worker_lifecycle_parked_tasks_do_not_drive_the_reactor_clock() {
        let pool = CorePool::new(1).unwrap();
        let (ready, entered) = std::sync::mpsc::channel();
        let (resume, parked) = oneshot::channel::<()>();
        let job = pool.spawn_on_core(0, async move {
            ready.send(()).unwrap();
            parked.await.unwrap();
        });
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        runtime.block_on(pool.spawn_on_core(0, async {})).unwrap();
        let changed = runtime.block_on(timeout(Duration::from_millis(400), pool.changed.wait()));
        let parked_stamp = pool.core_states[0].beat_ms.load(Ordering::Acquire);
        let active = pool.diagnostics().active_tasks;
        let heartbeat = pool.active_heartbeat_age();
        resume.send(()).unwrap();
        runtime.block_on(job).unwrap();
        pool.shutdown();
        assert_eq!(active, 1);
        assert_eq!(parked_stamp, 0, "idle reactor woke for a timer");
        assert!(changed.is_err(), "idle reactor woke for a timer");
        assert_eq!(heartbeat, None);
    }

    #[test]
    fn stalled_cores_names_only_a_blocked_reactor() {
        let pool = CorePool::new(2).unwrap();
        let bound = Duration::from_secs(1);
        let limit = 1000;
        let (entered, started) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let wedge = pool.spawn_on_core(1, async move {
            entered.send(()).unwrap();
            let _ = blocked.recv();
        });
        started.recv().unwrap();
        let stuck = pool.core_states[1].beat_ms.load(Ordering::Acquire);
        let since = stuck.checked_sub(1).expect("the wedged reactor is active");
        wait_past(&pool.core_states[0], stuck);
        assert!(pool.stalled_cores_at(since + limit, bound).is_empty());
        assert_eq!(pool.stalled_cores_at(since + limit + 1, bound), vec![1]);
        assert!(pool.active_heartbeat_age().is_some());
        release.send(()).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        runtime.block_on(wedge).unwrap();
        wait_past(&pool.core_states[1], stuck);
        assert!(pool.stalled_cores_at(since + limit + 1, bound).is_empty());
        pool.shutdown();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_core_sample_tells_a_blocked_thread_from_a_computing_one() {
        let pool = CorePool::new(2).unwrap();
        let (entered, started) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let waiting = pool.spawn_on_core(0, async move {
            entered.send(()).unwrap();
            let _ = blocked.recv();
        });
        started.recv().unwrap();
        let spin = Arc::new(AtomicBool::new(true));
        let spinning = spin.clone();
        let computing = pool.spawn_on_core(1, async move {
            while spinning.load(Ordering::Acquire) {
                std::hint::spin_loop();
            }
        });
        let used = Duration::from_millis(50);
        let waited = Instant::now();
        loop {
            let (blocked_state, _) = pool.core_states[0].sample();
            let (computing_state, computed) = pool.core_states[1].sample();
            if blocked_state == "waiting" && computing_state == "running" && computed >= Some(used)
            {
                break;
            }
            assert!(
                waited.elapsed() < Duration::from_secs(60),
                "{blocked_state} {computing_state} {computed:?}"
            );
            thread::yield_now();
        }
        let blocked_used = pool.core_states[0].sample().1.unwrap();
        assert!(blocked_used < used, "a blocked core used {blocked_used:?}");
        release.send(()).unwrap();
        spin.store(false, Ordering::Release);
        let runtime = compio::runtime::Runtime::new().unwrap();
        runtime.block_on(waiting).unwrap();
        runtime.block_on(computing).unwrap();
        pool.shutdown();
    }

    #[compio::test]
    async fn cancelled_backlog_releases_capacity_and_captures_before_worker_returns() {
        let pool = BlockingPool::new(1, 1);
        let (release, held) = std::sync::mpsc::channel();
        let (entered, running) = oneshot::channel();
        let first = submit_blocking(&pool, move || {
            let _ = entered.send(());
            let _ = held.recv_timeout(Duration::from_secs(5));
        })
        .unwrap();
        running.await.unwrap();
        for _ in 0..64 {
            let capture = Arc::new(vec![0u8; 4096]);
            let weak = Arc::downgrade(&capture);
            drop(submit_blocking(&pool, move || capture).unwrap());
            assert!(
                weak.upgrade().is_none(),
                "cancelled request retained its payload"
            );
        }
        let sibling = submit_blocking(&pool, || 42).unwrap();
        release.send(()).unwrap();
        first.await.unwrap();
        assert_eq!(sibling.await, Ok(42));
    }

    #[test]
    fn worker_deadline_includes_native_thread_destructors() {
        struct Held(std::sync::mpsc::Receiver<()>);
        impl Drop for Held {
            fn drop(&mut self) {
                let _ = self.0.recv_timeout(Duration::from_secs(3));
            }
        }
        thread_local! {
            static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
        }
        let (release, held) = std::sync::mpsc::channel();
        let (ready, entered) = std::sync::mpsc::channel();
        let worker = WorkerThread::spawn(thread::Builder::new(), move || {
            HELD.set(Some(Held(held)));
            ready.send(()).unwrap();
        })
        .unwrap();
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        let completion = worker.completion.clone();
        let started = Instant::now();
        let result = worker.join_until(started + Duration::from_millis(100));
        let elapsed = started.elapsed();
        let (lock, changed) = &*completion;
        let pending = lock.lock().unwrap();
        assert!(pending.late && pending.result.is_none());
        release.send(()).unwrap();
        let (mut finished, _) = changed
            .wait_timeout_while(pending, Duration::from_secs(2), |state| {
                state.result.is_none()
            })
            .unwrap();
        finished.result.take().unwrap().unwrap();
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::TimedOut));
        assert!(
            elapsed < Duration::from_secs(1),
            "native join blocked for {elapsed:?}"
        );
    }

    #[test]
    fn worker_lifecycle_reactor_shutdown_is_bounded_during_a_stall() {
        let pool = CorePool::new(1).unwrap();
        let (release, held) = std::sync::mpsc::channel();
        let (entered, running) = std::sync::mpsc::channel();
        let (exited, done) = std::sync::mpsc::channel();
        pool.spawn_on_core(0, async move {
            entered.send(()).unwrap();
            let _ = held.recv_timeout(Duration::from_secs(6));
            exited.send(()).unwrap();
        })
        .detach();
        running.recv_timeout(Duration::from_secs(2)).unwrap();
        let start = Instant::now();
        pool.shutdown();
        let elapsed = start.elapsed();
        let active = pool.diagnostics().active_tasks;
        let _ = release.send(());
        done.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            elapsed < Duration::from_secs(4),
            "stalled reactor owned shutdown for {elapsed:?}"
        );
        assert_eq!(active, 1);
        assert!(matches!(
            pool.try_spawn_on_core(0, async {}),
            Err(DispatchError::Closed)
        ));
    }

    #[test]
    fn worker_lifecycle_panicking_detached_result_does_not_strand_blocking_jobs() {
        struct Bomb;
        impl Drop for Bomb {
            fn drop(&mut self) {
                panic!("synthetic destructor panic");
            }
        }
        let pool = BlockingPool::new(1, 2);
        let (release, held) = std::sync::mpsc::channel();
        let (sent, received) = std::sync::mpsc::channel();
        submit_blocking(&pool, move || {
            held.recv_timeout(Duration::from_secs(3)).unwrap();
            Bomb
        })
        .unwrap()
        .detach();
        pool.submit(Box::new(move || sent.send(42).unwrap()))
            .unwrap();
        release.send(()).unwrap();
        assert_eq!(received.recv_timeout(Duration::from_secs(2)), Ok(42));
    }

    #[test]
    fn blocking_pool_stall_needs_a_waiting_job_or_sustained_rejection() {
        let bound = Duration::from_millis(200);
        let burst = BlockingPool::new(4, 64);
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        for _ in 0..64 {
            let done = done_tx.clone();
            burst
                .submit(Box::new(move || {
                    std::thread::sleep(Duration::from_millis(2));
                    let _ = done.send(());
                }))
                .unwrap();
        }
        for _ in 0..64 {
            done_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        std::thread::sleep(Duration::from_millis(250));
        assert!(!burst.stalled(bound));

        let wedged = BlockingPool::new(1, 2);
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (finished_tx, finished_rx) = std::sync::mpsc::channel::<()>();
        wedged
            .submit(Box::new(move || {
                let _ = release_rx.recv();
            }))
            .unwrap();
        std::thread::sleep(Duration::from_millis(250));
        assert!(!wedged.stalled(bound), "a running job alone is progress");
        for _ in 0..2 {
            let finished = finished_tx.clone();
            wedged
                .submit(Box::new(move || {
                    let _ = finished.send(());
                }))
                .unwrap();
        }
        assert_eq!(
            wedged.submit(Box::new(|| {})).unwrap_err(),
            DispatchError::Full
        );
        assert!(!wedged.stalled(bound));
        std::thread::sleep(Duration::from_millis(250));
        assert!(wedged.stalled(bound));
        release_tx.send(()).unwrap();
        for _ in 0..2 {
            finished_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while wedged.stalled(bound) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!wedged.stalled(bound));
    }

    #[test]
    fn a_progressing_backlog_does_not_count_as_a_blocking_pool_stall() {
        let bound = Duration::from_millis(500);
        let pool = BlockingPool::new(1, 3);
        let (release_first, first) = std::sync::mpsc::channel::<()>();
        let (release_second, second) = std::sync::mpsc::channel::<()>();
        let (started, second_started) = std::sync::mpsc::channel();
        let (finished, third_finished) = std::sync::mpsc::channel();
        pool.submit(Box::new(move || {
            let _ = first.recv();
        }))
        .unwrap();
        pool.submit(Box::new(move || {
            let _ = started.send(());
            let _ = second.recv();
        }))
        .unwrap();
        pool.submit(Box::new(move || {
            let _ = finished.send(());
        }))
        .unwrap();

        assert!(second_started.recv_timeout(bound * 2).is_err());
        assert!(pool.stalled(bound));
        release_first.send(()).unwrap();
        second_started.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!pool.stalled(bound));
        release_second.send(()).unwrap();
        third_finished.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[compio::test]
    async fn blocking_jobs_return_values_and_contain_panics() {
        assert_eq!(spawn_blocking(|| 7usize).await, Ok(7));
        let panicked = spawn_blocking(|| -> usize { panic!("synthetic blocking panic") }).await;
        assert_eq!(panicked, Err(TaskError::Panicked));
        assert_eq!(spawn_blocking(|| 8usize).await, Ok(8));
    }

    #[test]
    fn spawn_on_pool_dispatches_to_global_pool_and_falls_back_to_current_runtime() {
        struct GlobalGuard(Arc<CorePool>);
        impl Drop for GlobalGuard {
            fn drop(&mut self) {
                CorePool::clear_global();
                self.0.shutdown();
            }
        }

        assert_eq!(
            try_spawn_on_pool(async { 1usize }).unwrap_err(),
            DispatchError::Closed
        );

        let runtime = compio::runtime::Runtime::new().unwrap();
        let caller_thread = thread::current().id();
        let (fallback_core, fallback_thread) = runtime
            .block_on(async {
                spawn_on_pool(async { (CorePool::current_core_id(), thread::current().id()) }).await
            })
            .unwrap();
        assert_eq!(fallback_core, None);
        assert_eq!(fallback_thread, caller_thread);

        let pool = CorePool::new(2).unwrap();
        CorePool::install_global(pool.clone());
        let _guard = GlobalGuard(pool);
        let (pool_core, pool_thread) = runtime
            .block_on(async {
                spawn_on_pool(async { (CorePool::current_core_id(), thread::current().id()) }).await
            })
            .unwrap();
        assert!(pool_core.is_some());
        assert_ne!(pool_thread, caller_thread);
    }
    #[compio::test]
    async fn exec_fs_write_owned_and_read_round_trip() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ycoding-exec-fs-{}-{nanos}.txt",
            std::process::id()
        ));
        let payload = b"compio owned buffer round trip".to_vec();
        fs::write_owned(&path, payload.clone()).await.unwrap();
        assert!(fs::stat(&path).await.unwrap().is_file());
        assert_eq!(fs::read(&path).await.unwrap(), payload);
        fs::remove_file(&path).await.unwrap();
    }

    #[test]
    fn round_robin_skips_a_blocked_core() {
        let pool = CorePool::new_with_capacity(2, 1).unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let wedge = pool.spawn_on_core(0, async move {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("core 0 entered wedge");
        std::thread::sleep(Duration::from_millis(350));

        let runtime = compio::runtime::Runtime::new().unwrap();
        let outcome = runtime.block_on(timeout(Duration::from_secs(1), async {
            let mut cores = Vec::new();
            for _ in 0..6 {
                let core = pool
                    .spawn_round_robin(async { CorePool::current_core_id() })
                    .await
                    .unwrap();
                cores.push(core);
            }
            cores
        }));

        let (busy_tx, busy_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let busy = pool.spawn_on_core(1, async move {
            let _ = busy_tx.send(());
            let _ = resume_rx.recv();
        });
        busy_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let queued = pool.try_spawn_on_core(1, async {}).unwrap();
        let saturated = pool.try_spawn_round_robin(async {});
        resume_tx.send(()).unwrap();
        let _ = release_tx.send(());
        runtime.block_on(wedge).unwrap();
        runtime.block_on(busy).unwrap();
        runtime.block_on(queued).unwrap();
        let waited = saturated.map(|handle| runtime.block_on(handle));
        pool.shutdown();

        let cores = outcome.expect("round-robin work must not stall on a blocked core");
        assert_eq!(cores, vec![Some(1); 6]);
        assert_eq!(
            waited,
            Ok(Ok(())),
            "a job was dropped while a slow core still had room for it"
        );
        assert_eq!(pool.diagnostics().rejected_jobs, 0);
    }

    #[test]
    fn a_core_with_a_queued_flood_runs_accepted_work_before_taking_it_all() {
        let pool = CorePool::new_with_capacity(1, 512).unwrap();
        let (release, gate) = wedge_core(&pool, 0);
        let observer = pool.clone();
        let probe = pool
            .try_spawn_on_core(0, async move { observer.diagnostics().queue_depths[0] })
            .unwrap();
        let flood = (0..300)
            .map(|_| pool.try_spawn_on_core(0, async {}).unwrap())
            .collect::<Vec<_>>();

        release.send(()).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        let waiting = runtime.block_on(probe).unwrap();
        runtime.block_on(gate).unwrap();
        for job in flood {
            runtime.block_on(job).unwrap();
        }
        pool.shutdown();

        assert!(
            waiting > 0,
            "the core took the whole backlog before running any of it"
        );
    }

    fn wedge_core(
        pool: &Arc<CorePool>,
        core: usize,
    ) -> (std::sync::mpsc::Sender<()>, TaskHandle<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let wedge = pool.spawn_on_core(core, async move {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("core entered wedge");
        (release_tx, wedge)
    }

    #[compio::test]
    async fn read_pool_runs_on_its_own_reactor_while_core_pool_is_wedged() {
        let write = CorePool::new(1).unwrap();
        let read = ReadPool::new(1).unwrap();
        let (release, wedge) = wedge_core(&write, 0);
        let bound = Duration::from_millis(250);
        sleep(bound * 2).await;
        assert_eq!(write.stalled_cores(bound), vec![0]);
        assert!(read.stalled_cores(bound).is_empty());
        let result = timeout(
            Duration::from_secs(2),
            read.run_responsive(Duration::from_secs(1), async {
                thread::current().name().unwrap().to_owned()
            }),
        )
        .await;
        release.send(()).unwrap();
        wedge.await.unwrap();
        assert_eq!(result, Ok(Ok("ycoding-read-core-0".to_owned())));
        assert!(write.stalled_cores(bound).is_empty());
    }

    fn wait_past(state: &CoreState, beat: u64) {
        let waiting = Instant::now();
        while (1..=beat).contains(&state.beat_ms.load(Ordering::Acquire)) {
            assert!(
                waiting.elapsed() < Duration::from_secs(60),
                "the reactor iteration never ended"
            );
            thread::yield_now();
        }
    }

    #[compio::test]
    async fn idle_reactors_are_healthy_and_wedged_read_reactors_are_detected() {
        let write = CorePool::new(1).unwrap();
        let read = ReadPool::new(2).unwrap();
        let bound = Duration::from_secs(1);
        let limit = 1000;

        let (entered, started) = oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let wedge = read.0.spawn_on_core(0, async move {
            let _ = entered.send(());
            let _ = blocked.recv();
        });
        started.await.unwrap();
        let stuck = read.0.core_states[0].beat_ms.load(Ordering::Acquire);
        let since = stuck.checked_sub(1).expect("the wedged reactor is active");
        wait_past(&read.0.core_states[1], stuck);
        wait_past(&write.core_states[0], stuck);
        assert!(read.0.stalled_cores_at(since + limit, bound).is_empty());
        assert_eq!(read.0.stalled_cores_at(since + limit + 1, bound), vec![0]);
        assert!(write.stalled_cores_at(since + limit + 1, bound).is_empty());

        let sibling = read.run_responsive(Duration::from_secs(3600), async {
            thread::current().name().unwrap().to_owned()
        });
        assert_eq!(sibling.await, Ok("ycoding-read-core-1".to_owned()));
        wait_past(&read.0.core_states[1], stuck);
        assert_eq!(read.0.stalled_cores_at(since + limit + 1, bound), vec![0]);

        release.send(()).unwrap();
        wedge.await.unwrap();
        wait_past(&read.0.core_states[0], stuck);
        assert!(read.0.stalled_cores_at(since + limit + 1, bound).is_empty());
    }

    #[compio::test]
    async fn read_blocking_completes_while_heavy_blocking_capacity_is_exhausted() {
        let heavy = BlockingPool::new(1, 1);
        let (entered, started) = oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        heavy
            .submit(Box::new(move || {
                let _ = entered.send(());
                let _ = blocked.recv();
            }))
            .unwrap();
        timeout(Duration::from_secs(2), started)
            .await
            .unwrap()
            .unwrap();
        heavy.submit(Box::new(|| {})).unwrap();
        assert_eq!(heavy.submit(Box::new(|| {})), Err(DispatchError::Full));
        let worker = timeout(
            Duration::from_secs(2),
            spawn_read_blocking(|| thread::current().name().unwrap().to_owned()),
        )
        .await;
        release.send(()).unwrap();
        assert!(
            worker
                .unwrap()
                .unwrap()
                .starts_with("ycoding-read-blocking-")
        );
    }

    #[test]
    fn responsive_core_falls_back_to_the_excluded_core_when_siblings_cannot_serve() {
        let pool = CorePool::new(2).unwrap();
        let (release, wedge) = wedge_core(&pool, 1);
        std::thread::sleep(Duration::from_millis(450));
        for _ in 0..4 {
            assert_eq!(pool.select_responsive_core(Some(0)), 0);
        }
        assert_eq!(pool.select_responsive_core(Some(1)), 0);
        release.send(()).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        runtime.block_on(wedge).unwrap();

        pool.senders[1].close();
        for _ in 0..4 {
            assert_eq!(pool.select_responsive_core(Some(0)), 0);
            assert_eq!(pool.select_responsive_core(None), 0);
        }
        assert_eq!(*pool.ranked_cores(None).last().unwrap(), 1);
        pool.shutdown();
    }

    #[test]
    fn round_robin_never_lands_on_a_stalled_or_closed_core_while_a_healthy_core_has_room() {
        let pool = CorePool::new(3).unwrap();
        let (release, wedge) = wedge_core(&pool, 0);
        pool.senders[1].close();
        std::thread::sleep(Duration::from_millis(450));

        let runtime = compio::runtime::Runtime::new().unwrap();
        let outcome = runtime.block_on(timeout(Duration::from_secs(2), async {
            let mut cores = Vec::new();
            for _ in 0..6 {
                cores.push(
                    pool.try_spawn_round_robin(async { CorePool::current_core_id() })
                        .unwrap()
                        .await
                        .unwrap(),
                );
            }
            cores
        }));
        release.send(()).unwrap();
        runtime.block_on(wedge).unwrap();
        pool.shutdown();
        assert_eq!(outcome.unwrap(), vec![Some(2); 6]);
    }

    #[test]
    fn responsive_read_prefers_open_cores_and_settles_when_every_core_is_closed() {
        let pool = CorePool::new(2).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        let bound = Duration::from_secs(2);
        let (release, wedge) = wedge_core(&pool, 1);
        std::thread::sleep(Duration::from_millis(450));
        let core = runtime.block_on(timeout(
            Duration::from_secs(5),
            pool.read_responsive(Some(0), bound, async { CorePool::current_core_id() }),
        ));
        assert_eq!(core.unwrap(), Ok(Some(0)));
        release.send(()).unwrap();
        runtime.block_on(wedge).unwrap();

        pool.senders[0].close();
        let core = runtime
            .block_on(pool.read_responsive(Some(0), bound, async { CorePool::current_core_id() }));
        assert_eq!(core, Ok(Some(1)));
        pool.senders[1].close();
        let closed = runtime.block_on(pool.read_responsive(None, bound, async { 1usize }));
        assert_eq!(closed, Err(TaskError::Cancelled));
        pool.shutdown();
    }

    #[test]
    fn responsive_read_settles_overloaded_when_every_responsive_queue_stays_full() {
        let pool = CorePool::new_with_capacity(1, 1).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        let (release, wedge) = wedge_core(&pool, 0);
        let queued = pool.try_spawn_on_core(0, async { 1usize }).unwrap();
        let ran = Arc::new(AtomicUsize::new(0));
        let counted = ran.clone();
        let started = Instant::now();
        let outcome = runtime.block_on(timeout(
            Duration::from_secs(5),
            pool.read_responsive(None, Duration::from_millis(300), async move {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
        ));
        assert_eq!(outcome.unwrap(), Err(TaskError::Overloaded));
        assert!(started.elapsed() < Duration::from_secs(3));

        release.send(()).unwrap();
        runtime.block_on(wedge).unwrap();
        assert_eq!(runtime.block_on(queued), Ok(1));
        let recovered =
            runtime.block_on(pool.read_responsive(None, Duration::from_secs(2), async { 7usize }));
        assert_eq!(recovered, Ok(7));
        assert_eq!(ran.load(Ordering::SeqCst), 0, "a refused read never runs");
        pool.shutdown();
    }

    #[test]
    fn responsive_read_drops_queued_work_before_a_stalled_core_releases_its_queue() {
        let pool = CorePool::new_with_capacity(1, 1).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        let (release, wedge) = wedge_core(&pool, 0);
        let (sentinel, dropped) = async_channel::bounded::<()>(1);
        let ran = Arc::new(AtomicBool::new(false));
        let started = ran.clone();
        let mut read = Box::pin(
            pool.read_responsive(None, Duration::from_secs(5), async move {
                started.store(true, Ordering::Relaxed);
                drop(sentinel);
            }),
        );
        let admitted = runtime.block_on(async {
            assert!(futures_util::poll!(&mut read).is_pending());
            pool.senders[0].len() == 1
        });
        drop(read);
        let released = dropped.is_closed();
        release.send(()).unwrap();
        runtime.block_on(wedge).unwrap();
        pool.shutdown();
        assert!(admitted);
        assert!(released);
        assert!(!ran.load(Ordering::Relaxed));
    }

    #[test]
    fn responsive_read_moves_to_a_healthy_core_when_its_accepting_core_stalls() {
        let pool = CorePool::new(2).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        let (release, wedge) = wedge_core(&pool, 1);
        let ran = Arc::new(AtomicUsize::new(0));
        let counted = ran.clone();
        let outcome = runtime.block_on(timeout(
            Duration::from_secs(10),
            pool.read_responsive(Some(0), Duration::from_secs(5), async move {
                counted.fetch_add(1, Ordering::SeqCst);
                CorePool::current_core_id()
            }),
        ));
        assert_eq!(outcome.unwrap(), Ok(Some(0)));

        release.send(()).unwrap();
        runtime.block_on(wedge).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(ran.load(Ordering::SeqCst), 1, "a read starts exactly once");
        pool.shutdown();
    }

    #[test]
    fn responsive_read_that_started_on_a_core_that_then_wedges_settles_without_replay() {
        let pool = CorePool::new(2).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        let ran = Arc::new(AtomicUsize::new(0));
        let counted = ran.clone();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let started = Instant::now();
        let outcome = runtime.block_on(timeout(
            Duration::from_secs(10),
            pool.read_responsive(None, Duration::from_millis(500), async move {
                counted.fetch_add(1, Ordering::SeqCst);
                let _ = release_rx.recv();
            }),
        ));
        assert_eq!(outcome.unwrap(), Err(TaskError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(5));
        release_tx.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            ran.load(Ordering::SeqCst),
            1,
            "a started read is never replayed"
        );
        pool.shutdown();
    }

    #[test]
    fn blocking_pool_stalled_never_waits_on_the_queue_lock() {
        let now = Instant::now();
        let (pool, queued_at) = match now.checked_sub(Duration::from_secs(2)) {
            Some(epoch) => (
                BlockingPool::with_epoch(1, 4, epoch),
                now - Duration::from_secs(1),
            ),
            None => {
                let pool = BlockingPool::with_epoch(1, 4, now);
                std::thread::sleep(Duration::from_millis(600));
                (pool, now)
            }
        };
        let _held = pool.queue.lock().unwrap();
        assert!(!pool.stalled(Duration::from_millis(1)));
        pool.oldest_queued_ms
            .store(pool.mark(queued_at), Ordering::Release);
        assert!(pool.stalled(Duration::from_millis(500)));
    }

    #[test]
    fn drive_runtime_with_heartbeat_marks_active_during_poll_and_idle_while_parked() {
        let runtime = build_runtime().unwrap();
        let active = Arc::new(AtomicBool::new(false));
        let poll_starts = Arc::new(AtomicUsize::new(0));
        let poll_idles = Arc::new(AtomicUsize::new(0));
        let seen_active_during_poll = Arc::new(AtomicBool::new(false));
        let seen_idle_while_parked = Arc::new(AtomicBool::new(false));

        let (tx, rx) = oneshot::channel::<()>();
        let active_probe = active.clone();
        let seen_idle_probe = seen_idle_while_parked.clone();
        let releaser = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if !active_probe.load(Ordering::Acquire) {
                    seen_idle_probe.store(true, Ordering::Release);
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            let _ = tx.send(());
        });

        let active_in_future = active.clone();
        let seen_active_in_future = seen_active_during_poll.clone();
        let active_on_start = active.clone();
        let starts_cb = poll_starts.clone();
        let active_on_idle = active.clone();
        let idles_cb = poll_idles.clone();
        let output = drive_runtime_with_heartbeat(
            &runtime,
            async move {
                if active_in_future.load(Ordering::Acquire) {
                    seen_active_in_future.store(true, Ordering::Release);
                }
                let _ = rx.await;
                42usize
            },
            move || {
                starts_cb.fetch_add(1, Ordering::Relaxed);
                active_on_start.store(true, Ordering::Release);
            },
            move || {
                idles_cb.fetch_add(1, Ordering::Relaxed);
                active_on_idle.store(false, Ordering::Release);
            },
        );
        releaser.join().unwrap();
        assert_eq!(output, 42);
        assert!(seen_active_during_poll.load(Ordering::Acquire));
        assert!(seen_idle_while_parked.load(Ordering::Acquire));
        assert!(!active.load(Ordering::Acquire));
        assert!(poll_starts.load(Ordering::Relaxed) >= 1);
        assert!(poll_idles.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn blocking_diagnostics_tracks_active_and_queued_jobs() {
        let pool = BlockingPool::new(1, 4);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let first = submit_blocking(&pool, move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        })
        .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = submit_blocking(&pool, || 7usize).unwrap();
        let stats = pool.diagnostics();
        assert_eq!(stats.active_workers, 1);
        assert_eq!(stats.queued_jobs, 1);
        assert_eq!(stats.threads, 1);
        release_tx.send(()).unwrap();
        let runtime = build_runtime().unwrap();
        runtime.block_on(first).unwrap();
        assert_eq!(runtime.block_on(second).unwrap(), 7);
    }

    #[compio::test]
    async fn local_task_abort_waits_for_capture_drop_before_settling() {
        struct DropSignal {
            dropped: Arc<AtomicBool>,
            wait: Arc<WaitQueue>,
        }
        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::Release);
                self.wait.wake_all();
            }
        }

        let entered = Arc::new(WaitQueue::new());
        let dropped = Arc::new(AtomicBool::new(false));
        let wait = Arc::new(WaitQueue::new());
        let mut handle = spawn_local({
            let entered = entered.clone();
            let guard = DropSignal {
                dropped: dropped.clone(),
                wait: wait.clone(),
            };
            async move {
                let _guard = guard;
                entered.wake();
                std::future::pending::<()>().await;
            }
        });
        timeout(Duration::from_secs(1), entered.wait())
            .await
            .unwrap()
            .unwrap();
        handle.abort();
        let outcome = (&mut handle).await;
        assert_eq!(outcome, Err(TaskError::Cancelled));
        assert!(handle.is_finished());
        assert!(
            dropped.load(Ordering::Acquire),
            "spawn_local abort+await returned before pending future captures dropped"
        );

        let pool = CorePool::new(1).unwrap();
        let pool_check = pool.clone();
        pool.spawn_on_core(0, async move {
            for kind in [
                "on_core_local",
                "round_robin",
                "session_bounded",
                "write_bounded",
            ] {
                let entered = Arc::new(WaitQueue::new());
                let dropped = Arc::new(AtomicBool::new(false));
                let wait = Arc::new(WaitQueue::new());
                let make_future = {
                    let entered = entered.clone();
                    let guard = DropSignal {
                        dropped: dropped.clone(),
                        wait: wait.clone(),
                    };
                    move || async move {
                        let _guard = guard;
                        entered.wake();
                        std::future::pending::<()>().await;
                    }
                };
                let mut inner = match kind {
                    "on_core_local" => pool_check.try_spawn_on_core_local(0, make_future).unwrap(),
                    "round_robin" => pool_check.try_spawn_round_robin(make_future()).unwrap(),
                    "session_bounded" => pool_check
                        .spawn_for_session_bounded("ses_local_abort", make_future())
                        .await
                        .unwrap(),
                    "write_bounded" => {
                        pool_check
                            .spawn_write_bounded(0, WritePriority::Session, make_future())
                            .await
                    }
                    _ => unreachable!(),
                };
                timeout(Duration::from_secs(1), entered.wait())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(pool_check.diagnostics().active_tasks, 2, "{kind}");
                inner.abort();
                let outcome = (&mut inner).await;
                assert_eq!(outcome, Err(TaskError::Cancelled), "{kind}");
                assert!(inner.is_finished(), "{kind}");
                assert!(
                    dropped.load(Ordering::Acquire),
                    "{kind}: abort+await returned before future captures dropped"
                );
                assert_eq!(
                    pool_check.diagnostics().active_tasks,
                    1,
                    "{kind}: ActiveTaskGuard must drop before abort+await settles"
                );
            }
        })
        .await
        .unwrap();
        pool.shutdown();
    }

    #[compio::test]
    async fn local_task_drop_releases_captures_detach_completes_and_panic_settles_observably() {
        struct DropSignal {
            dropped: Arc<AtomicBool>,
            wait: Arc<WaitQueue>,
        }
        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::Release);
                self.wait.wake_all();
            }
        }

        let entered = Arc::new(WaitQueue::new());
        let dropped = Arc::new(AtomicBool::new(false));
        let dropped_wait = Arc::new(WaitQueue::new());
        let handle = spawn_local({
            let entered = entered.clone();
            let guard = DropSignal {
                dropped: dropped.clone(),
                wait: dropped_wait.clone(),
            };
            async move {
                let _guard = guard;
                entered.wake();
                std::future::pending::<()>().await;
            }
        });
        timeout(Duration::from_secs(1), entered.wait())
            .await
            .unwrap()
            .unwrap();
        drop(handle);
        timeout(Duration::from_secs(1), dropped_wait.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(dropped.load(Ordering::Acquire));

        let started = Arc::new(AtomicBool::new(false));
        let pre_dropped = Arc::new(AtomicBool::new(false));
        let pre_wait = Arc::new(WaitQueue::new());
        let pre_handle = spawn_local({
            let started = started.clone();
            let guard = DropSignal {
                dropped: pre_dropped.clone(),
                wait: pre_wait.clone(),
            };
            async move {
                let _guard = guard;
                started.store(true, Ordering::Release);
                std::future::pending::<()>().await;
            }
        });
        drop(pre_handle);
        timeout(Duration::from_secs(1), pre_wait.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(pre_dropped.load(Ordering::Acquire));
        assert!(!started.load(Ordering::Acquire));

        let (gate_tx, gate_rx) = oneshot::channel::<usize>();
        let (done_tx, done_rx) = oneshot::channel::<usize>();
        spawn_local(async move {
            let value = gate_rx.await.unwrap();
            let _ = done_tx.send(value + 1);
        })
        .detach();
        gate_tx.send(41).unwrap();
        assert_eq!(timeout(Duration::from_secs(1), done_rx).await, Ok(Ok(42)));

        let parked = Arc::new(WaitQueue::new());
        let (gate_tx, gate_rx) = oneshot::channel::<usize>();
        let (done_tx, done_rx) = oneshot::channel::<usize>();
        let handle = spawn_local({
            let parked = parked.clone();
            async move {
                parked.wake();
                let value = gate_rx.await.unwrap();
                let _ = done_tx.send(value + 2);
            }
        });
        timeout(Duration::from_secs(1), parked.wait())
            .await
            .unwrap()
            .unwrap();
        handle.detach();
        gate_tx.send(40).unwrap();
        assert_eq!(timeout(Duration::from_secs(1), done_rx).await, Ok(Ok(42)));

        let panic_dropped = Arc::new(AtomicBool::new(false));
        let panic_wait = Arc::new(WaitQueue::new());
        let mut panicking = spawn_local({
            let guard = DropSignal {
                dropped: panic_dropped.clone(),
                wait: panic_wait.clone(),
            };
            async move {
                let _guard = guard;
                yield_now().await;
                panic!("synthetic local task panic");
            }
        });
        let outcome = (&mut panicking).await;
        assert_eq!(outcome, Err(TaskError::Panicked));
        assert!(panicking.is_finished());
        assert!(panic_dropped.load(Ordering::Acquire));

        let detached_dropped = Arc::new(AtomicBool::new(false));
        let detached_wait = Arc::new(WaitQueue::new());
        spawn_local({
            let guard = DropSignal {
                dropped: detached_dropped.clone(),
                wait: detached_wait.clone(),
            };
            async move {
                let _guard = guard;
                yield_now().await;
                panic!("synthetic detached local task panic");
            }
        })
        .detach();
        timeout(Duration::from_secs(1), detached_wait.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(detached_dropped.load(Ordering::Acquire));
    }
}
