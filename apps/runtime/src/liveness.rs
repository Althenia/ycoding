use std::{
    io,
    sync::{Arc, LazyLock, Mutex, PoisonError, mpsc},
    thread::JoinHandle,
    time::Duration,
};
use ycoding_core::exec::CorePool;

pub(crate) const STALL_BOUND: Duration = Duration::from_secs(15);
pub(crate) const CRITICAL_STALL: Duration = Duration::from_secs(60);
pub(crate) const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(60);
const EXIT_SOFTWARE: i32 = 70;
const SAMPLE: Duration = Duration::from_secs(1);

#[cfg(test)]
static TEST_STALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(test)]
static TEST_STALLED_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[cfg(test)]
pub(crate) struct ForcedStall {
    _guard: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl Drop for ForcedStall {
    fn drop(&mut self) {
        TEST_STALLED.store(false, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(test)]
pub(crate) fn force_stalled() -> ForcedStall {
    let guard = TEST_STALLED_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    TEST_STALLED.store(true, std::sync::atomic::Ordering::Release);
    ForcedStall { _guard: guard }
}

pub(crate) fn stalled() -> bool {
    #[cfg(test)]
    if TEST_STALLED.load(std::sync::atomic::Ordering::Acquire) {
        return true;
    }
    CorePool::global().is_some_and(|pool| !pool.stalled_cores(STALL_BOUND).is_empty())
}

type Exit = Arc<dyn Fn() + Send + Sync>;

static PROCESS: LazyLock<Arc<Deadline>> = LazyLock::new(|| {
    Deadline::new(
        SHUTDOWN_DEADLINE,
        Arc::new(|| std::process::exit(EXIT_SOFTWARE)),
    )
});

/// Bounds managed shutdown. Once armed, the process exits if the ordered shutdown has not
/// disarmed it within the deadline, so a wedged owner always releases its leases.
pub(crate) struct Deadline {
    limit: Duration,
    exit: Exit,
    armed: Mutex<Option<mpsc::Sender<()>>>,
}

impl Deadline {
    pub(crate) fn process() -> Arc<Self> {
        PROCESS.clone()
    }

    pub(crate) fn new(limit: Duration, exit: Exit) -> Arc<Self> {
        Arc::new(Self {
            limit,
            exit,
            armed: Mutex::new(None),
        })
    }

    pub(crate) fn arm(&self) {
        let mut armed = self.armed.lock().unwrap_or_else(PoisonError::into_inner);
        if armed.is_some() {
            return;
        }
        let (disarm, disarmed) = mpsc::channel::<()>();
        let limit = self.limit;
        let exit = self.exit.clone();
        let spawned = std::thread::Builder::new()
            .name("ycoding-shutdown-deadline".into())
            .spawn(move || {
                if matches!(
                    disarmed.recv_timeout(limit),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    tracing::error!(
                        deadline_ms = limit.as_millis() as u64,
                        "managed shutdown exceeded its deadline; exiting"
                    );
                    exit();
                }
            });
        match spawned {
            Ok(_) => *armed = Some(disarm),
            Err(error) => tracing::error!(%error, "managed shutdown deadline could not start"),
        }
    }

    pub(crate) fn disarm(&self) {
        self.armed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

/// Watches core reactor heartbeats from a plain thread, so it keeps running when every
/// reactor is wedged. A stall past `critical` requests the managed stop once and arms the
/// shutdown deadline; recovery never depends on memory size.
pub(crate) struct Supervisor {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

pub(crate) struct Bounds {
    pub stall: Duration,
    pub critical: Duration,
    pub sample: Duration,
}

impl Bounds {
    pub(crate) fn production() -> Self {
        Self {
            stall: STALL_BOUND,
            critical: CRITICAL_STALL,
            sample: SAMPLE,
        }
    }
}

impl Supervisor {
    pub(crate) fn start(
        pool: Arc<CorePool>,
        bounds: Bounds,
        deadline: Arc<Deadline>,
        request_stop: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("ycoding-liveness".into())
            .spawn(move || {
                let mut request_stop = Some(request_stop);
                let mut reported = Vec::new();
                while matches!(
                    stopped.recv_timeout(bounds.sample),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    let stalled = pool.stalled_cores(bounds.stall);
                    if stalled != reported {
                        if stalled.is_empty() {
                            tracing::info!("core reactors recovered");
                        } else {
                            tracing::warn!(
                                cores = ?stalled,
                                bound_ms = bounds.stall.as_millis() as u64,
                                "core reactor stalled"
                            );
                        }
                        reported = stalled;
                    }
                    let wedged = pool.stalled_cores(bounds.critical);
                    if !wedged.is_empty()
                        && let Some(request_stop) = request_stop.take()
                    {
                        tracing::error!(
                            cores = ?wedged,
                            bound_ms = bounds.critical.as_millis() as u64,
                            "core reactor wedged; stopping the managed service"
                        );
                        deadline.arm();
                        request_stop();
                    }
                }
            })?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Bounds, Deadline, Supervisor};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::{Duration, Instant},
    };
    use ycoding_core::exec::CorePool;

    #[test]
    fn deadline_exits_only_when_shutdown_overruns_it() {
        let exits = Arc::new(AtomicUsize::new(0));
        let counted = exits.clone();
        let deadline = Deadline::new(
            Duration::from_millis(50),
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
        );
        deadline.arm();
        deadline.disarm();
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(exits.load(Ordering::SeqCst), 0);
        deadline.arm();
        deadline.arm();
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(exits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_wedged_core_requests_one_stop_and_arms_the_deadline() {
        let pool = CorePool::new(2).unwrap();
        let exits = Arc::new(AtomicUsize::new(0));
        let counted = exits.clone();
        let deadline = Deadline::new(
            Duration::from_millis(200),
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let (stopped_tx, stopped_rx) = mpsc::channel();
        let supervisor = Supervisor::start(
            pool.clone(),
            Bounds {
                stall: Duration::from_secs(1),
                critical: Duration::from_secs(2),
                sample: Duration::from_millis(50),
            },
            deadline.clone(),
            move || {
                let _ = stopped_tx.send(Instant::now());
            },
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(2500));
        assert!(pool.stalled_cores(Duration::from_secs(1)).is_empty());
        assert!(stopped_rx.try_recv().is_err());

        let (release_tx, release_rx) = mpsc::channel::<()>();
        let wedge = pool.spawn_on_core(1, async move {
            let _ = release_rx.recv();
        });
        let wedged_at = Instant::now();
        let stopped_at = stopped_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("a wedged core must request the managed stop");
        assert!(stopped_at.duration_since(wedged_at) >= Duration::from_millis(1500));
        assert_eq!(pool.stalled_cores(Duration::from_secs(1)), vec![1]);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(exits.load(Ordering::SeqCst), 1);
        assert!(stopped_rx.recv_timeout(Duration::from_millis(300)).is_err());

        release_tx.send(()).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        runtime.block_on(wedge).unwrap();
        drop(supervisor);
        pool.shutdown();
    }
}
