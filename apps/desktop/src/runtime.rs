use futures_channel::oneshot;
use futures_util::{
    StreamExt as _,
    future::{Either, select},
    stream::FuturesUnordered,
};
use maitake_sync::WaitQueue;
use std::{
    fmt,
    future::Future,
    io,
    pin::{Pin, pin},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    thread::{self, JoinHandle as ThreadHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskError {
    Cancelled,
    Panicked,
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

struct AbortState {
    aborted: AtomicBool,
    waiters: WaitQueue,
}

#[derive(Clone)]
pub struct AbortHandle {
    state: Arc<AbortState>,
}

impl fmt::Debug for AbortHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AbortHandle")
            .field("aborted", &self.state.aborted.load(Ordering::Acquire))
            .finish()
    }
}

impl AbortHandle {
    fn new() -> Self {
        Self {
            state: Arc::new(AbortState {
                aborted: AtomicBool::new(false),
                waiters: WaitQueue::new(),
            }),
        }
    }

    pub fn abort(&self) {
        if !self.state.aborted.swap(true, Ordering::AcqRel) {
            self.state.waiters.close();
        }
    }

    async fn wait(&self) {
        if self.state.aborted.load(Ordering::Acquire) {
            return;
        }
        let _ = self.state.waiters.wait().await;
    }
}

struct FinishGuard(Arc<AtomicBool>);

impl Drop for FinishGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

enum HandleKind<T> {
    Local(compio::runtime::JoinHandle<Result<T, TaskError>>),
    Remote(oneshot::Receiver<Result<T, TaskError>>),
    Empty,
}

#[must_use = "dropping TaskHandle cancels the task; call detach() to run it in the background"]
pub struct TaskHandle<T> {
    kind: HandleKind<T>,
    abort: AbortHandle,
    finished: Arc<AtomicBool>,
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
    pub fn abort(&self) {
        self.abort.abort();
    }

    pub fn abort_handle(&self) -> AbortHandle {
        self.abort.clone()
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub fn detach(mut self) {
        if let HandleKind::Local(handle) = std::mem::replace(&mut self.kind, HandleKind::Empty) {
            handle.detach();
        }
    }
}

impl<T> Drop for TaskHandle<T> {
    fn drop(&mut self) {
        if !matches!(self.kind, HandleKind::Empty) {
            self.abort.abort();
        }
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
                    Poll::Ready(res.map_err(TaskError::from).and_then(|inner| inner))
                }
            },
            HandleKind::Remote(rx) => match Pin::new(rx).poll(cx) {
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

type CompioJob = Box<dyn FnOnce() + Send + 'static>;

const MAX_REMOTE_TASKS: usize = 256;

#[derive(Default)]
struct Admission(Arc<AtomicUsize>);

impl Admission {
    fn acquire(&self) -> Option<Permit> {
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |active| {
                (active < MAX_REMOTE_TASKS).then_some(active + 1)
            })
            .ok()?;
        Some(Permit(self.0.clone()))
    }
}

struct Permit(Arc<AtomicUsize>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

pub struct CompioHandle {
    admission: Admission,
    sender: async_channel::Sender<CompioJob>,
    thread: Mutex<Option<ThreadHandle<()>>>,
}

impl fmt::Debug for CompioHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompioHandle")
            .field("closed", &self.sender.is_closed())
            .finish()
    }
}

impl CompioHandle {
    pub fn new(name: impl Into<String>) -> io::Result<Self> {
        let (tx, rx) = async_channel::bounded::<CompioJob>(MAX_REMOTE_TASKS);
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<io::Result<()>>(1);
        let thread = thread::Builder::new().name(name.into()).spawn(move || {
            let mut proactor = compio::driver::ProactorBuilder::new();
            proactor.thread_pool_limit(16);
            let mut builder = compio::runtime::RuntimeBuilder::new();
            builder.with_proactor(proactor);
            let runtime = match builder.build() {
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
        })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                admission: Admission::default(),
                sender: tx,
                thread: Mutex::new(Some(thread)),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err(io::Error::other(
                    "compio runtime thread exited during startup",
                ))
            }
        }
    }

    pub fn spawn<F>(&self, future: F) -> TaskHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let abort = AbortHandle::new();
        let signal = abort.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let done = finished.clone();
        let (result_tx, result_rx) = oneshot::channel();
        let Some(permit) = self.admission.acquire() else {
            finished.store(true, Ordering::Release);
            return TaskHandle {
                kind: HandleKind::Remote(result_rx),
                abort,
                finished,
            };
        };
        let future = Box::pin(future);
        let job: CompioJob = Box::new(move || {
            let task = compio::runtime::spawn(future);
            compio::runtime::spawn(async move {
                let _permit = permit;
                let _guard = FinishGuard(done);
                let mut task = task;
                let outcome = match select(pin!(signal.wait()), Pin::new(&mut task)).await {
                    Either::Left(((), _)) => {
                        drop(task);
                        Err(TaskError::Cancelled)
                    }
                    Either::Right((res, _)) => res.map_err(TaskError::from),
                };
                let _ = result_tx.send(outcome);
            })
            .detach();
        });
        if self.sender.try_send(job).is_err() {
            finished.store(true, Ordering::Release);
        }
        TaskHandle {
            kind: HandleKind::Remote(result_rx),
            abort,
            finished,
        }
    }

    pub fn block_on<F>(&self, future: F) -> Result<F::Output, TaskError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let permit = self.admission.acquire().ok_or(TaskError::Cancelled)?;
        let (tx, rx) = async_channel::bounded(1);
        let future = Box::pin(future);
        let job: CompioJob = Box::new(move || {
            let task = compio::runtime::spawn(future);
            compio::runtime::spawn(async move {
                let _permit = permit;
                let outcome = task.await.map_err(TaskError::from);
                let _ = tx.try_send(outcome);
            })
            .detach();
        });
        if self.sender.try_send(job).is_err() {
            return Err(TaskError::Cancelled);
        }
        rx.recv_blocking().unwrap_or(Err(TaskError::Cancelled))
    }

    pub fn shutdown(&self) {
        self.sender.close();
        let handle = self
            .thread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(handle) = handle
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for CompioHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) fn spawn<F>(future: F) -> TaskHandle<F::Output>
where
    F: Future + 'static,
{
    let abort = AbortHandle::new();
    let signal = abort.clone();
    let finished = Arc::new(AtomicBool::new(false));
    let done = finished.clone();
    let future = Box::pin(future);
    let handle = compio::runtime::spawn(async move {
        let _guard = FinishGuard(done);
        match select(pin!(signal.wait()), pin!(future)).await {
            Either::Left(((), _)) => Err(TaskError::Cancelled),
            Either::Right((value, _)) => Ok(value),
        }
    });
    TaskHandle {
        kind: HandleKind::Local(handle),
        abort,
        finished,
    }
}

pub(crate) fn spawn_blocking<F, T>(f: F) -> compio::runtime::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    compio::runtime::spawn_blocking(f)
}

pub(crate) struct JoinSet<T> {
    tasks: FuturesUnordered<TaskHandle<T>>,
}

impl<T> JoinSet<T> {
    pub(crate) fn new() -> Self {
        Self {
            tasks: FuturesUnordered::new(),
        }
    }

    pub(crate) fn spawn<F>(&mut self, future: F) -> AbortHandle
    where
        F: Future<Output = T> + 'static,
    {
        let task = spawn(future);
        let abort = task.abort_handle();
        self.tasks.push(task);
        abort
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.tasks.len()
    }

    pub(crate) async fn join_next(&mut self) -> Option<Result<T, TaskError>> {
        self.tasks.next().await
    }

    pub(crate) async fn shutdown(&mut self) {
        for task in self.tasks.iter() {
            task.abort();
        }
        while self.tasks.next().await.is_some() {}
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Elapsed;

pub(crate) async fn sleep(duration: Duration) {
    let _ = compio::runtime::spawn(compio::time::sleep(duration)).await;
}

pub(crate) async fn sleep_until(deadline: Instant) {
    let _ = compio::runtime::spawn(compio::time::sleep_until(deadline)).await;
}

pub(crate) async fn timeout<F: Future>(
    duration: Duration,
    future: F,
) -> Result<F::Output, Elapsed> {
    match select(pin!(future), pin!(sleep(duration))).await {
        Either::Left((output, _)) => Ok(output),
        Either::Right(((), _)) => Err(Elapsed),
    }
}

pub(crate) struct Interval {
    period: Duration,
    next: Instant,
}

impl Interval {
    pub(crate) async fn tick(&mut self) -> Instant {
        let now = Instant::now();
        if self.next > now {
            sleep_until(self.next).await;
        }
        let fired = Instant::now();
        if self.period.is_zero() {
            self.next = fired;
        } else {
            let mut next = self.next + self.period;
            while next <= fired {
                next += self.period;
            }
            self.next = next;
        }
        fired
    }
}

#[cfg(unix)]
pub(crate) fn interval(period: Duration) -> Interval {
    interval_at(Instant::now(), period)
}

pub(crate) fn interval_at(start: Instant, period: Duration) -> Interval {
    Interval {
        period,
        next: start,
    }
}

#[cfg(test)]
pub(crate) async fn yield_now() {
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

pub(crate) struct KillOnDrop(Option<u32>);

impl KillOnDrop {
    pub(crate) fn new(pid: u32) -> Self {
        Self((pid != 0).then_some(pid))
    }

    pub(crate) fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            #[cfg(unix)]
            if let Ok(pid) = libc::pid_t::try_from(pid)
                && pid > 0
            {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
            #[cfg(not(unix))]
            let _ = pid;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_with_a_large_state_starts_on_a_thread_with_a_small_stack() {
        let sum = std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| {
                compio::runtime::Runtime::new().unwrap().block_on(async {
                    let held = [1u8; 96 * 1024];
                    spawn(async move {
                        sleep(Duration::from_millis(1)).await;
                        held.iter().map(|&byte| usize::from(byte)).sum::<usize>()
                    })
                    .await
                })
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(sum, Ok(96 * 1024));
    }

    #[test]
    fn desktop_admission_is_bounded() {
        let handle = CompioHandle::new("ycoding-bounded-bridge").unwrap();
        assert_eq!(handle.sender.capacity(), Some(MAX_REMOTE_TASKS));
        let slots = (0..MAX_REMOTE_TASKS)
            .map(|_| handle.admission.acquire().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(handle.block_on(async { 1 }), Err(TaskError::Cancelled));
        drop(slots);
        assert_eq!(handle.block_on(async { 2 }), Ok(2));
        handle.shutdown();
    }

    #[test]
    fn compio_handle_bridges_spawn_block_on_and_cancellation() {
        let handle = CompioHandle::new("ycoding-desktop-bridge-test").unwrap();
        let value = handle
            .block_on(async {
                sleep(Duration::from_millis(5)).await;
                42usize
            })
            .unwrap();
        assert_eq!(value, 42);

        let pending = handle.spawn(std::future::pending::<()>());
        assert!(!pending.is_finished());
        pending.abort();
        let cancelled = handle.block_on(pending);
        assert_eq!(cancelled, Ok(Err(TaskError::Cancelled)));

        handle.shutdown();
    }
}
