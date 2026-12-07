use futures_channel::oneshot;
use futures_util::{
    Stream, StreamExt,
    future::{Either, select},
    stream::FuturesUnordered,
};
use maitake_sync::WaitQueue;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fmt,
    future::Future,
    io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    pin::{Pin, pin},
    sync::{
        Arc, Mutex, RwLock, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    thread::{self, JoinHandle as ThreadHandle},
    time::{Duration, Instant},
};

thread_local! {
    static CURRENT_CORE: Cell<Option<usize>> = const { Cell::new(None) };
    static HTTP_CLIENTS: RefCell<HashMap<u64, cyper::Client>> = RefCell::new(HashMap::new());
}

static NEXT_HTTP_CLIENT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct HttpClient {
    id: u64,
    factory: Arc<dyn Fn() -> cyper::Result<cyper::Client> + Send + Sync>,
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
        }
    }

    pub fn default_client() -> Self {
        Self::new(|| http_client_builder().use_rustls_default().build())
    }

    pub fn no_redirect() -> Self {
        Self::new(|| {
            http_client_builder()
                .use_rustls_default()
                .redirect(cyper::redirect::Policy::none())
                .build()
        })
    }

    pub fn client(&self) -> cyper::Result<cyper::Client> {
        if let Some(client) = HTTP_CLIENTS.with(|clients| clients.borrow().get(&self.id).cloned()) {
            return Ok(client);
        }
        install_crypto_provider();
        let client = (self.factory)()?;
        HTTP_CLIENTS.with(|clients| {
            clients.borrow_mut().insert(self.id, client.clone());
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskError {
    Cancelled,
    Panicked,
}

impl TaskError {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    pub fn is_panic(&self) -> bool {
        matches!(self, Self::Panicked)
    }
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("task was cancelled"),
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

enum HandleKind<T> {
    Local(compio::runtime::JoinHandle<T>),
    Remote {
        result: oneshot::Receiver<Result<T, TaskError>>,
        cancel: Option<oneshot::Sender<()>>,
        finished: Arc<AtomicBool>,
    },
    Empty,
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

    pub fn abort(&mut self) {
        match std::mem::replace(&mut self.kind, HandleKind::Empty) {
            HandleKind::Local(handle) => drop(handle),
            HandleKind::Remote { cancel, .. } => {
                if let Some(cancel) = cancel {
                    let _ = cancel.send(());
                }
            }
            HandleKind::Empty => {}
        }
    }

    pub fn detach(mut self) {
        match std::mem::replace(&mut self.kind, HandleKind::Empty) {
            HandleKind::Local(handle) => handle.detach(),
            HandleKind::Remote { mut cancel, .. } => {
                drop(cancel.take());
            }
            HandleKind::Empty => {}
        }
    }

    pub fn is_finished(&self) -> bool {
        match &self.kind {
            HandleKind::Local(handle) => handle.is_finished(),
            HandleKind::Remote { finished, .. } => finished.load(Ordering::Acquire),
            HandleKind::Empty => true,
        }
    }
}

impl<T> Drop for TaskHandle<T> {
    fn drop(&mut self) {
        self.abort();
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
            HandleKind::Empty => Poll::Ready(Err(TaskError::Cancelled)),
        }
    }
}

type CoreJob = Box<dyn FnOnce() + Send + 'static>;

pub struct CorePool {
    senders: Vec<async_channel::Sender<CoreJob>>,
    threads: Mutex<Vec<ThreadHandle<()>>>,
    next_core: AtomicUsize,
}

impl fmt::Debug for CorePool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CorePool")
            .field("cores", &self.senders.len())
            .finish()
    }
}

impl CorePool {
    pub fn default_cores() -> usize {
        thread::available_parallelism()
            .map(NonZeroUsize::get)
            .unwrap_or(1)
    }

    pub fn new(cores: usize) -> io::Result<Arc<Self>> {
        let cores = cores.max(1);
        let mut senders = Vec::with_capacity(cores);
        let mut threads: Vec<ThreadHandle<()>> = Vec::with_capacity(cores);
        for core_id in 0..cores {
            let (tx, rx) = async_channel::unbounded::<CoreJob>();
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<io::Result<()>>(1);
            let handle = thread::Builder::new()
                .name(format!("ycoding-core-{core_id}"))
                .stack_size(8 * 1024 * 1024)
                .spawn(move || {
                    CURRENT_CORE.set(Some(core_id));
                    let runtime = match compio::runtime::Runtime::new() {
                        Ok(runtime) => {
                            let _ = ready_tx.send(Ok(()));
                            runtime
                        }
                        Err(error) => {
                            let _ = ready_tx.send(Err(error));
                            return;
                        }
                    };
                    runtime.block_on(async move {
                        while let Ok(job) = rx.recv().await {
                            job();
                        }
                    });
                    CURRENT_CORE.set(None);
                })?;
            match ready_rx.recv() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    drop(senders);
                    for thread in threads {
                        let _ = thread.join();
                    }
                    let _ = handle.join();
                    return Err(error);
                }
                Err(_) => {
                    drop(senders);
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
            threads.push(handle);
        }
        Ok(Arc::new(Self {
            senders,
            threads: Mutex::new(threads),
            next_core: AtomicUsize::new(0),
        }))
    }

    pub fn cores(&self) -> usize {
        self.senders.len()
    }

    pub fn current_core_id() -> Option<usize> {
        CURRENT_CORE.get()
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

    pub fn spawn_on_core<F>(&self, core: usize, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let core = core % self.senders.len();
        if CURRENT_CORE.get() == Some(core) && compio::runtime::Runtime::try_current().is_some() {
            return TaskHandle::from_local(compio::runtime::spawn(future));
        }
        let (result_tx, result_rx) = oneshot::channel();
        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
        let finished = Arc::new(AtomicBool::new(false));
        let done_flag = finished.clone();
        let job: CoreJob = Box::new(move || {
            let task = compio::runtime::spawn(future);
            compio::runtime::spawn(async move {
                let mut task = task;
                let mut cancel_rx = cancel_rx;
                let outcome = match select(Pin::new(&mut cancel_rx), Pin::new(&mut task)).await {
                    Either::Left((Ok(()), _)) => {
                        drop(task);
                        Err(TaskError::Cancelled)
                    }
                    Either::Left((Err(_), _)) => task.await.map_err(TaskError::from),
                    Either::Right((res, _)) => res.map_err(TaskError::from),
                };
                done_flag.store(true, Ordering::Release);
                let _ = result_tx.send(outcome);
            })
            .detach();
        });
        if self.senders[core].try_send(job).is_err() {
            finished.store(true, Ordering::Release);
        }
        TaskHandle {
            kind: HandleKind::Remote {
                result: result_rx,
                cancel: Some(cancel_tx),
                finished,
            },
        }
    }

    pub fn spawn_for_session<F>(&self, session_id: &str, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let core = self.core_for_session(session_id);
        self.spawn_on_core(core, future)
    }

    pub fn spawn_round_robin<F>(&self, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let core = self.next_core.fetch_add(1, Ordering::Relaxed) % self.senders.len();
        self.spawn_on_core(core, future)
    }

    pub fn shutdown(&self) {
        for sender in &self.senders {
            sender.close();
        }
        let threads = std::mem::take(
            &mut *self
                .threads
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        let current = thread::current().id();
        for handle in threads {
            if handle.thread().id() != current {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for CorePool {
    fn drop(&mut self) {
        self.shutdown();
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

pub fn spawn<F>(future: F) -> TaskHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    if compio::runtime::Runtime::try_current().is_some() {
        TaskHandle::from_local(compio::runtime::spawn(Box::pin(future)))
    } else if let Some(pool) = CorePool::global() {
        pool.spawn_round_robin(future)
    } else {
        TaskHandle::from_local(compio::runtime::spawn(Box::pin(future)))
    }
}

pub fn spawn_local<F>(future: F) -> TaskHandle<F::Output>
where
    F: Future + 'static,
{
    TaskHandle::from_local(compio::runtime::spawn(Box::pin(future)))
}

pub fn spawn_pinned<F>(session_id: &str, future: F) -> TaskHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    if let Some(pool) = CorePool::global() {
        pool.spawn_for_session(session_id, future)
    } else {
        TaskHandle::from_local(compio::runtime::spawn(Box::pin(future)))
    }
}

pub fn spawn_blocking<F, T>(f: F) -> TaskHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    if compio::runtime::Runtime::try_current().is_some() {
        TaskHandle::from_local(compio::runtime::spawn_blocking(f))
    } else if let Some(pool) = CorePool::global() {
        pool.spawn_round_robin(async move {
            compio::runtime::spawn_blocking(f)
                .await
                .unwrap_or_else(|_| panic!("blocking task panicked"))
        })
    } else {
        TaskHandle::from_local(compio::runtime::spawn_blocking(f))
    }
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
        self.tasks = FuturesUnordered::new();
    }

    pub async fn shutdown(&mut self) {
        self.abort_all();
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
        })
    }

    fn cancel(&self) {
        if self.cancelled.swap(true, Ordering::AcqRel) {
            return;
        }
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
        if std::fs::metadata(&path).is_ok_and(|meta| !meta.is_file()) {
            return spawn_blocking(move || std::fs::read(&path))
                .await
                .map_err(io::Error::other)?;
        }
        compio::runtime::spawn(async move { compio::fs::read(&path).await })
            .await
            .map_err(io::Error::from)?
    }

    pub async fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
        let bytes = read(path).await?;
        String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub async fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
        let path = path.as_ref().to_path_buf();
        let data = contents.as_ref().to_vec();
        compio::runtime::spawn(async move { compio::fs::write(&path, data).await.0 })
            .await
            .map_err(io::Error::from)?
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
}
