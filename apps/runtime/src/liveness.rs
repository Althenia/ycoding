use std::{
    io,
    sync::{
        Arc, LazyLock, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use ycoding_core::exec::{self, CorePool, ReadPool};
use ycoding_core::ycoding_store::analytics::operations::{self, Metric, Outcome};

pub(crate) const STALL_BOUND: Duration = Duration::from_secs(15);
pub(crate) const CRITICAL_STALL: Duration = Duration::from_secs(60);
pub(crate) const CRITICAL_STALL_CEILING: Duration = Duration::from_secs(300);
pub(crate) const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(60);
const EXIT_SOFTWARE: i32 = 70;
const SAMPLE: Duration = Duration::from_secs(1);
const IDLE_SAMPLE: Duration = Duration::from_secs(5);

#[cfg(test)]
static TEST_STALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(test)]
static TEST_LIVENESS_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// Serializes tests that observe or change process-wide liveness, and lets them force
/// `stalled()` while they hold it.
#[cfg(test)]
pub(crate) struct Exclusive {
    _guard: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl Exclusive {
    pub(crate) fn force(&self, stalled: bool) {
        TEST_STALLED.store(stalled, Ordering::Release);
    }
}

#[cfg(test)]
impl Drop for Exclusive {
    fn drop(&mut self) {
        TEST_STALLED.store(false, Ordering::Release);
    }
}

#[cfg(test)]
pub(crate) fn exclusive() -> Exclusive {
    let guard = TEST_LIVENESS_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    Exclusive { _guard: guard }
}

/// Reports the reason a component stopped making progress for at least the given bound,
/// or `None` while it is live.
pub(crate) type Check = Arc<dyn Fn(Duration) -> Option<&'static str> + Send + Sync>;

type Detail = Arc<dyn Fn() -> String + Send + Sync>;

struct Probe {
    id: u64,
    name: &'static str,
    check: Check,
    detail: Option<Detail>,
}

static PROBES: Mutex<Vec<Probe>> = Mutex::new(Vec::new());
static NEXT_PROBE: AtomicU64 = AtomicU64::new(1);

/// Keeps a liveness probe registered; dropping it unregisters the probe.
pub(crate) struct ProbeGuard(u64);

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        PROBES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|probe| probe.id != self.0);
    }
}

pub(crate) fn register_probe(name: &'static str, check: Check) -> ProbeGuard {
    register(name, check, None)
}

pub(crate) fn register_store_probe(client: ycoding_core::ycoding_store::Client) -> ProbeGuard {
    let writer = client.clone();
    register(
        "store",
        Arc::new(move |bound| {
            if client.is_fenced() {
                Some("store_fenced")
            } else {
                client.writer_stalled(bound).then_some("writer_stalled")
            }
        }),
        Some(Arc::new(move || match writer.write_in_progress() {
            Some(write) => format!(
                "{} age_ms={} waiting={}",
                write.operation,
                write.age.as_millis(),
                write.waiting
            ),
            None => "idle".to_owned(),
        })),
    )
}

fn store_write() -> String {
    let detail = PROBES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find_map(|probe| probe.detail.clone());
    detail.map_or_else(|| "unknown".to_owned(), |detail| detail())
}

fn register(name: &'static str, check: Check, detail: Option<Detail>) -> ProbeGuard {
    let id = NEXT_PROBE.fetch_add(1, Ordering::Relaxed);
    PROBES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Probe {
            id,
            name,
            check,
            detail,
        });
    ProbeGuard(id)
}

/// Progress marker for a worker or reactor. A busy owner that stops beating for a bound is
/// stalled; an owner parked waiting for input marks itself idle and never counts as stalled.
pub(crate) struct Heartbeat {
    epoch: Instant,
    last_ms: AtomicU64,
    idle: AtomicBool,
}

impl Heartbeat {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            epoch: Instant::now(),
            last_ms: AtomicU64::new(0),
            idle: AtomicBool::new(false),
        })
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(crate) fn beat(&self) {
        self.last_ms.store(self.now_ms(), Ordering::Release);
        self.idle.store(false, Ordering::Release);
    }

    pub(crate) fn idle(&self) {
        self.last_ms.store(self.now_ms(), Ordering::Release);
        self.idle.store(true, Ordering::Release);
    }

    pub(crate) fn stalled(&self, bound: Duration) -> bool {
        let bound = u64::try_from(bound.as_millis()).unwrap_or(u64::MAX);
        !self.idle.load(Ordering::Acquire)
            && self
                .now_ms()
                .saturating_sub(self.last_ms.load(Ordering::Acquire))
                >= bound
    }
}

/// Records the first time a component failed permanently, such as a listener or worker that
/// exited while the runtime still served.
pub(crate) struct Tripwire {
    epoch: Instant,
    tripped_ms: AtomicU64,
}

impl Tripwire {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            epoch: Instant::now(),
            tripped_ms: AtomicU64::new(0),
        })
    }

    fn mark(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis())
            .unwrap_or(u64::MAX - 1)
            .saturating_add(1)
    }

    pub(crate) fn trip(&self) {
        let _ =
            self.tripped_ms
                .compare_exchange(0, self.mark(), Ordering::AcqRel, Ordering::Acquire);
    }

    pub(crate) fn tripped(&self, bound: Duration) -> bool {
        let bound = u64::try_from(bound.as_millis()).unwrap_or(u64::MAX);
        let since = self.tripped_ms.load(Ordering::Acquire);
        since != 0 && self.mark().saturating_sub(since) >= bound
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stall {
    Cores(Vec<usize>),
    ReadCores(Vec<usize>),
    BlockingPool,
    ReadBlockingPool,
    Probe {
        component: &'static str,
        reason: &'static str,
    },
}

impl Stall {
    fn component(&self) -> &'static str {
        match self {
            Self::Cores(_) => "core_reactor",
            Self::ReadCores(_) => "read_reactor",
            Self::BlockingPool => "blocking_pool",
            Self::ReadBlockingPool => "read_blocking_pool",
            Self::Probe { component, .. } => component,
        }
    }

    fn reason(&self) -> &'static str {
        match self {
            Self::Cores(_) | Self::ReadCores(_) => "heartbeat_stopped",
            Self::BlockingPool | Self::ReadBlockingPool => "queued_job_waiting",
            Self::Probe { reason, .. } => reason,
        }
    }
}

fn stalls(pool: Option<&CorePool>, bound: Duration) -> Vec<Stall> {
    let probes = PROBES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|probe| (probe.name, probe.check.clone()))
        .collect::<Vec<_>>();
    let cores = pool
        .map(|pool| pool.stalled_cores(bound))
        .unwrap_or_default();
    let read_cores = ReadPool::global()
        .map(|pool| pool.stalled_cores(bound))
        .unwrap_or_default();
    (!cores.is_empty())
        .then_some(Stall::Cores(cores))
        .into_iter()
        .chain((!read_cores.is_empty()).then_some(Stall::ReadCores(read_cores)))
        .chain(exec::blocking_pool_stalled(bound).then_some(Stall::BlockingPool))
        .chain(exec::read_blocking_pool_stalled(bound).then_some(Stall::ReadBlockingPool))
        .chain(probes.into_iter().filter_map(|(component, check)| {
            check(bound).map(|reason| Stall::Probe { component, reason })
        }))
        .collect()
}

fn core_stalls(pool: Option<&CorePool>, bound: Duration) -> Vec<exec::CoreStall> {
    pool.map(|pool| pool.stall_details(bound))
        .unwrap_or_default()
        .into_iter()
        .chain(
            ReadPool::global()
                .map(|pool| pool.stall_details(bound))
                .unwrap_or_default(),
        )
        .collect()
}

fn report_core(stall: &exec::CoreStall, moment: &'static str, tick_late: Duration, load: f64) {
    let cpu = stall
        .cpu
        .map_or_else(|| "unknown".to_owned(), |cpu| cpu.as_millis().to_string());
    tracing::warn!(
        moment,
        role = stall.role,
        core = stall.core,
        running = stall.running.unwrap_or("unlabelled task"),
        running_ms = stall.running_for.as_millis() as u64,
        last = stall.last.unwrap_or("none"),
        thread_state = stall.thread_state,
        cpu_ms = %cpu,
        tick_late_ms = tick_late.as_millis() as u64,
        load_per_core = load,
        lifecycle = crate::locations::lifecycle_uses().as_str(),
        "core stopped beating"
    );
}

pub(crate) fn stalled() -> bool {
    #[cfg(test)]
    if TEST_STALLED.load(Ordering::Acquire) {
        return true;
    }
    !stalls(CorePool::global().as_deref(), STALL_BOUND).is_empty()
}

type Exit = Arc<dyn Fn() + Send + Sync>;

/// Leaves without atexit handlers or static destructors: a wedged thread may still hold the
/// state those destructors need, which would turn the bounded exit into another hang.
fn exit_immediately() {
    #[cfg(unix)]
    unsafe {
        libc::_exit(EXIT_SOFTWARE)
    }
    #[cfg(not(unix))]
    std::process::exit(EXIT_SOFTWARE)
}

static PROCESS: LazyLock<Arc<Deadline>> =
    LazyLock::new(|| Deadline::new(SHUTDOWN_DEADLINE, Arc::new(exit_immediately)));

/// Bounds shutdown. Once armed, the process exits if the ordered shutdown has not disarmed it
/// within the deadline, so a wedged owner always releases its leases.
pub(crate) struct Deadline {
    limit: Duration,
    exit: Exit,
    armed: Mutex<Option<(mpsc::Sender<()>, Instant)>>,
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
                    exit();
                }
            });
        match spawned {
            Ok(_) => *armed = Some((disarm, Instant::now() + limit)),
            Err(_) => {
                drop(armed);
                (self.exit)();
            }
        }
    }

    pub(crate) fn expires(&self) -> Option<Instant> {
        self.armed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|(_, expires)| *expires)
    }

    pub(crate) fn disarm(&self) {
        self.armed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

/// Watches core reactor heartbeats, blocking pools and every registered probe from a plain
/// thread, so it keeps running when every reactor is wedged. A stall past `critical`, seen on two
/// consecutive on-schedule samples, requests the managed stop once and arms the shutdown
/// deadline; recovery never depends on memory size.
pub(crate) struct Supervisor {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<exec::WorkerThread<()>>,
}

pub(crate) type Load = Arc<dyn Fn() -> f64 + Send + Sync>;

fn host_load() -> f64 {
    #[cfg(unix)]
    {
        let mut average = [0.0_f64; 1];
        if unsafe { libc::getloadavg(average.as_mut_ptr(), 1) } == 1 {
            let processors =
                std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
            return average[0] / processors as f64;
        }
    }
    0.0
}

pub(crate) struct Bounds {
    pub stall: Duration,
    pub critical: Duration,
    pub ceiling: Duration,
    pub sample: Duration,
    pub load: Load,
}

impl Bounds {
    pub(crate) fn production() -> Self {
        Self {
            stall: STALL_BOUND,
            critical: CRITICAL_STALL,
            ceiling: CRITICAL_STALL_CEILING,
            sample: SAMPLE,
            load: Arc::new(host_load),
        }
    }

    fn stop_bound(&self, load: f64) -> Duration {
        let stretch = if load > 1.0 { load.min(1_000.0) } else { 1.0 };
        self.critical
            .mul_f64(stretch)
            .min(self.ceiling.max(self.critical))
    }
}

impl Supervisor {
    pub(crate) fn start(
        pool: Option<Arc<CorePool>>,
        bounds: Bounds,
        deadline: Arc<Deadline>,
        request_stop: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        Self::start_with_dispatch(pool, bounds, deadline, None, request_stop)
    }

    fn start_with_dispatch(
        pool: Option<Arc<CorePool>>,
        bounds: Bounds,
        deadline: Arc<Deadline>,
        dispatch: Option<tracing::Dispatch>,
        request_stop: impl FnOnce() + Send + 'static,
    ) -> io::Result<Self> {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = exec::WorkerThread::spawn(
            std::thread::Builder::new().name("ycoding-liveness".into()),
            move || {
                let _dispatch = dispatch.as_ref().map(tracing::dispatcher::set_default);
                let mut request_stop = Some(request_stop);
                let mut reported = Vec::new();
                let mut reported_cores = Vec::new();
                let mut sampled = Instant::now();
                let mut suspected = false;
                loop {
                    let has_active_reactor = pool
                        .as_deref()
                        .and_then(CorePool::active_heartbeat_age)
                        .is_some()
                        || ReadPool::global()
                            .and_then(|pool| pool.active_heartbeat_age())
                            .is_some();
                    let wait = if bounds.sample == SAMPLE
                        && reported.is_empty()
                        && !suspected
                        && !has_active_reactor
                    {
                        IDLE_SAMPLE.min(bounds.stall / 3).max(bounds.sample)
                    } else {
                        bounds.sample
                    };
                    if !matches!(
                        stopped.recv_timeout(wait),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                    // Measured before the probes run: a slow probe is not a paused process.
                    let wake_elapsed = sampled.elapsed();
                    let tick_late = wake_elapsed.saturating_sub(wait);
                    let probing = Instant::now();
                    let stalled = stalls(pool.as_deref(), bounds.stall);
                    if !matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                        break;
                    }
                    let load = (bounds.load)();
                    let stop_bound = bounds.stop_bound(load);
                    let wedged = stalls(pool.as_deref(), stop_bound);
                    if !matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                        break;
                    }
                    let probed = probing.elapsed();
                    sampled = Instant::now();
                    // A pause of the whole process (stop signal, debugger, VM or scheduler
                    // starvation) ages every progress marker together with this sampler. Discard
                    // a sample the sampler itself was late for, and act only on a wedge that is
                    // still present one on-schedule sample later, after live owners have run.
                    if wake_elapsed >= bounds.stall {
                        tracing::warn!(
                            paused_ms = wake_elapsed.as_millis() as u64,
                            "liveness sampling resumed after the process was not scheduled"
                        );
                        suspected = false;
                        continue;
                    }
                    for (metric, age) in [
                        (
                            Metric::CoreReactorHeartbeatAgeMicros,
                            pool.as_deref().and_then(CorePool::active_heartbeat_age),
                        ),
                        (
                            Metric::ReadReactorHeartbeatAgeMicros,
                            ReadPool::global().and_then(|pool| pool.active_heartbeat_age()),
                        ),
                    ] {
                        if let Some(age) = age {
                            operations::record(
                                metric,
                                age.as_micros().try_into().unwrap_or(u64::MAX),
                                Outcome::Ok,
                            );
                        }
                    }
                    if probed >= bounds.stall {
                        tracing::error!(
                            probe_ms = probed.as_millis() as u64,
                            "liveness probes took longer than the stall bound"
                        );
                    }
                    let confirmed = std::mem::replace(&mut suspected, !wedged.is_empty());
                    let cores = core_stalls(pool.as_deref(), bounds.stall);
                    for stall in cores
                        .iter()
                        .filter(|stall| !reported_cores.contains(&(stall.role, stall.core)))
                    {
                        report_core(stall, "late", tick_late, load);
                    }
                    reported_cores = cores.iter().map(|stall| (stall.role, stall.core)).collect();
                    if stalled != reported {
                        if stalled.is_empty() {
                            operations::record(Metric::RuntimeStall, 1, Outcome::Ok);
                            tracing::info!("runtime components recovered");
                        }
                        for stall in stalled.iter().filter(|stall| !reported.contains(stall)) {
                            operations::record(Metric::RuntimeStall, 1, Outcome::Timeout);
                            tracing::warn!(
                                component = stall.component(),
                                reason = stall.reason(),
                                detail = ?stall,
                                bound_ms = bounds.stall.as_millis() as u64,
                                stop_bound_ms = stop_bound.as_millis() as u64,
                                load_per_core = load,
                                store_write = store_write().as_str(),
                                "runtime component stalled"
                            );
                        }
                        reported = stalled;
                    }
                    if confirmed
                        && !wedged.is_empty()
                        && let Some(request_stop) = request_stop.take()
                    {
                        for stall in &core_stalls(pool.as_deref(), stop_bound) {
                            report_core(stall, "stop", tick_late, load);
                        }
                        for stall in &wedged {
                            tracing::error!(
                                component = stall.component(),
                                reason = stall.reason(),
                                detail = ?stall,
                                bound_ms = stop_bound.as_millis() as u64,
                                load_per_core = load,
                                "runtime component wedged; stopping the runtime"
                            );
                        }
                        deadline.arm();
                        request_stop();
                    }
                }
            },
        )?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take()
            && let Err(error) = thread.join_until(Instant::now() + Duration::from_secs(2))
        {
            tracing::error!(%error, "liveness supervisor shutdown failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Bounds, Deadline, Heartbeat, Load, Supervisor, Tripwire, exclusive, register_probe, stalled,
    };
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        },
        time::{Duration, Instant},
    };
    use ycoding_core::exec::CorePool;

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

    impl Logs {
        fn lines(&self, message: &str) -> Vec<String> {
            String::from_utf8(self.0.lock().unwrap().clone())
                .unwrap()
                .lines()
                .filter(|line| line.contains(message))
                .map(str::to_owned)
                .collect()
        }

        fn reports(&self) -> Vec<String> {
            self.lines("core stopped beating")
        }
    }

    async fn holds_the_lifecycle_and_blocks(
        lifecycle: Arc<crate::locations::Lifecycle>,
        started: mpsc::Sender<()>,
        released: mpsc::Receiver<()>,
    ) {
        let _held = lifecycle.write();
        started.send(()).unwrap();
        released.recv_timeout(Duration::from_secs(20)).unwrap();
    }

    #[test]
    fn a_blocked_core_is_reported_once_with_its_work_and_the_lifecycle_holder() {
        let _exclusive = exclusive();
        let logs = Logs::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _subscriber = tracing::subscriber::set_default(subscriber);
        let pool = CorePool::new(2).unwrap();
        let (started, running) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let blocked = pool.spawn_on_core(
            1,
            holds_the_lifecycle_and_blocks(Arc::default(), started, released),
        );
        running.recv_timeout(Duration::from_secs(10)).unwrap();
        let (deadline, _exits) = counting_deadline(Duration::from_secs(60));
        let supervisor = Supervisor::start_with_dispatch(
            Some(pool.clone()),
            Bounds {
                stall: Duration::from_millis(500),
                critical: Duration::from_secs(60),
                ceiling: Duration::from_secs(60),
                load: load_of(0.0),
                sample: Duration::from_millis(20),
            },
            deadline,
            Some(tracing::dispatcher::get_default(Clone::clone)),
            || {},
        )
        .unwrap();
        let waited = Instant::now();
        while logs.reports().is_empty() && waited.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(400));
        let reports = logs.reports();
        release.send(()).unwrap();
        compio::runtime::Runtime::new()
            .unwrap()
            .block_on(blocked)
            .unwrap();
        drop(supervisor);
        assert_eq!(reports.len(), 1, "{reports:?}");
        let age = reports[0]
            .split("running_ms=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|value| value.parse::<u64>().ok());
        assert!(age.is_some_and(|age| age >= 400), "{}", reports[0]);
        for expected in [
            "role=\"write\"",
            "core=1",
            "running=\"ycoding_runtime::liveness::tests::holds_the_lifecycle_and_blocks\"",
            "running_ms=",
            "ycoding-core-1 holds write",
            "moment=\"late\"",
            "tick_late_ms=",
            "load_per_core=",
            if cfg!(target_os = "macos") {
                "thread_state=\"waiting\""
            } else {
                "thread_state=\"unknown\""
            },
        ] {
            assert!(reports[0].contains(expected), "{expected}: {}", reports[0]);
        }
        let cpu = reports[0]
            .split("cpu_ms=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next());
        assert_eq!(
            cpu.is_some_and(|value| value.parse::<u64>().is_ok()),
            cfg!(target_os = "macos"),
            "{}",
            reports[0]
        );
    }

    #[test]
    fn a_held_store_write_is_named_with_its_age_and_the_writes_waiting_behind_it() {
        use ycoding_core::ycoding_store::{Catalog, Metadata, Options, Store};

        let _exclusive = exclusive();
        let logs = Logs::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _subscriber = tracing::subscriber::set_default(subscriber);
        let store =
            Store::disposable(Options::core(), Catalog::EMPTY, Metadata::new([7; 16], 1)).unwrap();
        let (started, running) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let held = store
            .client()
            .submit(move |_| {
                started.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(20)).unwrap();
                Ok(())
            })
            .unwrap();
        running.recv_timeout(Duration::from_secs(10)).unwrap();
        let queued = store.client().submit(|_| Ok(())).unwrap();
        let _probe = super::register_store_probe(store.client());
        let (deadline, _exits) = counting_deadline(Duration::from_secs(60));
        let supervisor = Supervisor::start_with_dispatch(
            None,
            Bounds {
                stall: Duration::from_millis(100),
                critical: Duration::from_secs(60),
                ceiling: Duration::from_secs(60),
                load: load_of(0.0),
                sample: Duration::from_millis(20),
            },
            deadline,
            Some(tracing::dispatcher::get_default(Clone::clone)),
            || {},
        )
        .unwrap();
        let named = || {
            logs.lines("runtime component stalled")
                .into_iter()
                .find(|line| line.contains("component=\"store\""))
        };
        let waited = Instant::now();
        while named().is_none() && waited.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let report = named();
        release.send(()).unwrap();
        held.wait().unwrap();
        queued.wait().unwrap();
        drop(supervisor);
        store.shutdown().unwrap();
        let report = report.expect("the held write was never reported");
        for expected in [
            "store_write=\"ycoding_runtime::liveness::tests::a_held_store_write_is_named",
            "age_ms=",
            "waiting=1",
        ] {
            assert!(report.contains(expected), "{expected}: {report}");
        }
    }

    fn load_of(load_per_core: f64) -> Load {
        Arc::new(move || load_per_core)
    }

    struct Watched {
        logs: Logs,
        stopped: mpsc::Receiver<()>,
        started: Instant,
        _subscriber: tracing::subscriber::DefaultGuard,
        _supervisor: Supervisor,
    }

    fn watch(critical: u64, ceiling: u64, load_per_core: f64) -> Watched {
        let logs = Logs::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _subscriber = tracing::subscriber::set_default(subscriber);
        let (deadline, _exits) = counting_deadline(Duration::from_secs(60));
        let (stop, stopped) = mpsc::channel();
        let started = Instant::now();
        let _supervisor = Supervisor::start_with_dispatch(
            None,
            Bounds {
                stall: Duration::from_millis(500),
                critical: Duration::from_millis(critical),
                ceiling: Duration::from_millis(ceiling),
                sample: Duration::from_millis(20),
                load: load_of(load_per_core),
            },
            deadline,
            Some(tracing::dispatcher::get_default(Clone::clone)),
            move || {
                let _ = stop.send(());
            },
        )
        .unwrap();
        Watched {
            logs,
            stopped,
            started,
            _subscriber,
            _supervisor,
        }
    }

    fn silent_component(name: &'static str) -> (Arc<Heartbeat>, super::ProbeGuard) {
        let heartbeat = Heartbeat::new();
        heartbeat.beat();
        let probe = register_probe(name, {
            let heartbeat = heartbeat.clone();
            Arc::new(move |bound| heartbeat.stalled(bound).then_some("consumer_stalled"))
        });
        (heartbeat, probe)
    }

    fn assert_names(lines: &[String], expected: &[&str]) {
        for expected in expected {
            assert!(
                lines.first().is_some_and(|line| line.contains(expected)),
                "{expected}: {lines:?}"
            );
        }
    }

    #[test]
    fn production_stops_after_one_minute_without_load_and_never_later_than_five() {
        let bounds = Bounds::production();
        for (load_per_core, seconds) in [
            (0.0, 60),
            (1.0, 60),
            (2.0, 120),
            (5.0, 300),
            (80.0, 300),
            (f64::NAN, 60),
        ] {
            assert_eq!(
                bounds.stop_bound(load_per_core),
                Duration::from_secs(seconds),
                "{load_per_core}"
            );
        }
    }

    #[test]
    fn a_slow_component_that_keeps_moving_under_load_is_not_stopped() {
        let _liveness = exclusive();
        let (heartbeat, _probe) = silent_component("slow_lane");
        let watched = watch(1_000, 5_000, 3.0);
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(1_500));
            heartbeat.beat();
        }
        assert!(watched.stopped.try_recv().is_err());
        assert_names(
            &watched.logs.lines("runtime component stalled"),
            &["slow_lane", "stop_bound_ms=3000", "load_per_core=3"],
        );
    }

    #[test]
    fn a_rebuild_that_keeps_reading_outlives_the_stop_bound() {
        let _liveness = exclusive();
        let (heartbeat, _probe) = silent_component("session_index_recovery");
        let watched = watch(1_000, 5_000, 1.0);
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(400));
            heartbeat.beat();
        }
        assert!(watched.started.elapsed() > Duration::from_millis(3_000));
        assert!(watched.stopped.try_recv().is_err());
    }

    #[test]
    fn a_rebuild_that_stops_reading_is_stopped_at_the_bound() {
        let _liveness = exclusive();
        let (heartbeat, _probe) = silent_component("session_index_recovery");
        let watched = watch(1_000, 5_000, 1.0);
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(400));
            heartbeat.beat();
        }
        watched
            .stopped
            .recv_timeout(Duration::from_secs(10))
            .expect("a rebuild that stops reading must stop the runtime");
        assert_names(
            &watched.logs.lines("runtime component wedged"),
            &["session_index_recovery", "bound_ms=1000"],
        );
    }

    #[test]
    fn a_stuck_component_without_load_stops_at_the_bound() {
        let _liveness = exclusive();
        let (_heartbeat, _probe) = silent_component("stuck_lane");
        let watched = watch(1_000, 5_000, 0.5);
        watched
            .stopped
            .recv_timeout(Duration::from_secs(10))
            .expect("a stuck component must stop the runtime");
        let waited = watched.started.elapsed();
        assert!(
            waited >= Duration::from_millis(900) && waited < Duration::from_millis(2_500),
            "{waited:?}"
        );
        assert_names(
            &watched.logs.lines("runtime component wedged"),
            &["stuck_lane", "bound_ms=1000", "load_per_core=0.5"],
        );
    }

    #[test]
    fn a_stuck_component_under_heavy_load_stops_by_the_ceiling() {
        let _liveness = exclusive();
        let (_heartbeat, _probe) = silent_component("stuck_lane");
        let watched = watch(1_000, 2_000, 40.0);
        watched
            .stopped
            .recv_timeout(Duration::from_secs(10))
            .expect("load must not keep a stuck component alive");
        let waited = watched.started.elapsed();
        assert!(
            waited >= Duration::from_millis(1_900) && waited < Duration::from_millis(3_500),
            "{waited:?}"
        );
        assert_names(
            &watched.logs.lines("runtime component wedged"),
            &["stuck_lane", "bound_ms=2000", "load_per_core=40"],
        );
    }

    #[test]
    fn a_stuck_component_is_stopped_while_another_one_keeps_writing() {
        let _liveness = exclusive();
        let (_stuck, _stuck_probe) = silent_component("stuck_lane");
        let (moving, _moving_probe) = silent_component("moving_lane");
        let watched = watch(1_000, 5_000, 0.0);
        let waited = Instant::now();
        while watched.stopped.try_recv().is_err() {
            assert!(waited.elapsed() < Duration::from_secs(10), "never stopped");
            moving.beat();
            std::thread::sleep(Duration::from_millis(50));
        }
        let wedged = watched.logs.lines("runtime component wedged");
        assert_names(&wedged, &["stuck_lane"]);
        assert!(
            !wedged.iter().any(|line| line.contains("moving_lane")),
            "{wedged:?}"
        );
    }

    fn counting_deadline(limit: Duration) -> (Arc<Deadline>, Arc<AtomicUsize>) {
        let exits = Arc::new(AtomicUsize::new(0));
        let counted = exits.clone();
        let deadline = Deadline::new(
            limit,
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
        );
        (deadline, exits)
    }

    #[test]
    fn deadline_exits_only_when_shutdown_overruns_it() {
        let (deadline, exits) = counting_deadline(Duration::from_millis(50));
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
    #[cfg(unix)]
    fn deadline_exits_even_if_stderr_is_locked() {
        const CHILD: &str = "YCODING_TEST_LOCKED_STDERR_DEADLINE";
        if std::env::var_os(CHILD).is_some() {
            let _stderr = std::io::stderr().lock();
            let deadline =
                Deadline::new(Duration::from_millis(50), Arc::new(super::exit_immediately));
            deadline.arm();
            std::thread::park_timeout(Duration::from_secs(5));
            std::process::exit(97);
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "liveness::tests::deadline_exits_even_if_stderr_is_locked",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(super::EXIT_SOFTWARE));
    }

    #[test]
    fn a_wedged_core_requests_one_stop_and_arms_the_deadline() {
        let _liveness = exclusive();
        let logs = Logs::default();
        let writer = logs.clone();
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish(),
        );
        let pool = CorePool::new(2).unwrap();
        let (deadline, exits) = counting_deadline(Duration::from_millis(200));
        let (stopped_tx, stopped_rx) = mpsc::channel();
        let supervisor = Supervisor::start_with_dispatch(
            Some(pool.clone()),
            Bounds {
                stall: Duration::from_secs(1),
                critical: Duration::from_secs(2),
                ceiling: Duration::from_secs(2),
                load: load_of(0.0),
                sample: Duration::from_millis(50),
            },
            deadline.clone(),
            Some(tracing::dispatcher::get_default(Clone::clone)),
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
        let at_stop = logs.lines("moment=\"stop\"");
        assert_eq!(at_stop.len(), 1, "{at_stop:?}");
        assert!(at_stop[0].contains("core=1"), "{}", at_stop[0]);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(exits.load(Ordering::SeqCst), 1);
        assert!(stopped_rx.recv_timeout(Duration::from_millis(300)).is_err());

        release_tx.send(()).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        runtime.block_on(wedge).unwrap();
        drop(supervisor);
        pool.shutdown();
    }

    #[test]
    fn a_stalled_probe_reports_unhealthy_stops_once_and_recovers_when_cleared() {
        let _liveness = exclusive();
        assert!(!stalled());
        let wedged = Arc::new(AtomicBool::new(false));
        let since = Arc::new(std::sync::Mutex::new(None::<Instant>));
        let probe = register_probe("store_writer", {
            let wedged = wedged.clone();
            let since = since.clone();
            Arc::new(move |bound| {
                let since = *since.lock().unwrap();
                (wedged.load(Ordering::Acquire)
                    && since.is_some_and(|since: Instant| since.elapsed() >= bound))
                .then_some("writer_stalled")
            })
        });
        let (deadline, exits) = counting_deadline(Duration::from_millis(200));
        let (stopped_tx, stopped_rx) = mpsc::channel();
        let supervisor = Supervisor::start(
            None,
            Bounds {
                stall: Duration::from_secs(2),
                critical: Duration::from_secs(3),
                ceiling: Duration::from_secs(3),
                load: load_of(0.0),
                sample: Duration::from_millis(50),
            },
            deadline,
            move || {
                let _ = stopped_tx.send(());
            },
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert!(stopped_rx.try_recv().is_err());

        *since.lock().unwrap() = Some(Instant::now() - super::STALL_BOUND);
        wedged.store(true, Ordering::Release);
        assert!(stalled());
        stopped_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("a wedged probe must request the stop");
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(exits.load(Ordering::SeqCst), 1);
        assert!(stopped_rx.recv_timeout(Duration::from_millis(300)).is_err());

        wedged.store(false, Ordering::Release);
        assert!(!stalled());
        drop(supervisor);
        drop(probe);
        wedged.store(true, Ordering::Release);
        assert!(!stalled(), "a dropped probe no longer reports");
    }

    #[test]
    fn a_process_wide_pause_is_not_a_wedge_but_a_lasting_one_still_stops() {
        let _liveness = exclusive();
        let heartbeat = Heartbeat::new();
        let frozen = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let beater = std::thread::spawn({
            let heartbeat = heartbeat.clone();
            let frozen = frozen.clone();
            let done = done.clone();
            move || {
                while !done.load(Ordering::Acquire) {
                    if !frozen.load(Ordering::Acquire) {
                        heartbeat.beat();
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });
        let pause = Arc::new(AtomicBool::new(false));
        let scheduler = register_probe("scheduler", {
            let pause = pause.clone();
            let frozen = frozen.clone();
            Arc::new(move |_| {
                if pause.swap(false, Ordering::AcqRel) {
                    frozen.store(true, Ordering::Release);
                    std::thread::sleep(Duration::from_millis(2500));
                    frozen.store(false, Ordering::Release);
                }
                None
            })
        });
        let component = register_probe("component", {
            let heartbeat = heartbeat.clone();
            Arc::new(move |bound| heartbeat.stalled(bound).then_some("reactor_stalled"))
        });
        let (deadline, exits) = counting_deadline(Duration::from_secs(30));
        let (stopped_tx, stopped_rx) = mpsc::channel();
        let supervisor = Supervisor::start(
            None,
            Bounds {
                stall: Duration::from_secs(1),
                critical: Duration::from_secs(2),
                ceiling: Duration::from_secs(2),
                load: load_of(0.0),
                sample: Duration::from_millis(50),
            },
            deadline,
            move || {
                let _ = stopped_tx.send(());
            },
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));

        pause.store(true, Ordering::Release);
        assert!(
            stopped_rx.recv_timeout(Duration::from_secs(4)).is_err(),
            "a pause that froze the supervisor and the component alike is not a wedge"
        );

        frozen.store(true, Ordering::Release);
        stopped_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("a component that stays wedged after the pause must stop the runtime");
        assert_eq!(exits.load(Ordering::SeqCst), 0);

        drop(supervisor);
        drop(component);
        drop(scheduler);
        done.store(true, Ordering::Release);
        beater.join().unwrap();
    }

    #[test]
    fn heartbeats_count_only_busy_silence_and_tripwires_wait_for_their_bound() {
        let heartbeat = Heartbeat::new();
        heartbeat.beat();
        assert!(!heartbeat.stalled(Duration::from_millis(100)));
        std::thread::sleep(Duration::from_millis(150));
        assert!(heartbeat.stalled(Duration::from_millis(100)));
        heartbeat.idle();
        std::thread::sleep(Duration::from_millis(150));
        assert!(!heartbeat.stalled(Duration::from_millis(100)));
        heartbeat.beat();
        assert!(!heartbeat.stalled(Duration::from_millis(100)));

        let tripwire = Tripwire::new();
        assert!(!tripwire.tripped(Duration::ZERO));
        tripwire.trip();
        assert!(tripwire.tripped(Duration::ZERO));
        assert!(!tripwire.tripped(Duration::from_secs(60)));
    }

    #[test]
    fn supervisor_retirement_does_not_wait_on_a_wedged_probe_or_sample_again() {
        let _liveness = exclusive();
        let (entered, blocked) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let held = std::sync::Mutex::new(held);
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let probe = register_probe(
            "blocked",
            Arc::new(move |_| {
                if seen.fetch_add(1, Ordering::Relaxed) == 0 {
                    entered.send(()).unwrap();
                    let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(6));
                }
                Some("blocked")
            }),
        );
        let (deadline, exits) = counting_deadline(Duration::from_secs(30));
        let (stop, stopped) = mpsc::channel();
        let supervisor = Supervisor::start(
            None,
            Bounds {
                sample: Duration::from_millis(10),
                load: load_of(0.0),
                ..Bounds::production()
            },
            deadline,
            move || {
                let _ = stop.send(());
            },
        )
        .unwrap();
        blocked.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        drop(supervisor);
        let elapsed = started.elapsed();
        let _ = release.send(());
        assert_eq!(
            stopped.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        drop(probe);
        assert!(
            elapsed < Duration::from_secs(4),
            "wedged probe owned shutdown for {elapsed:?}"
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(exits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_slow_probe_is_not_mistaken_for_a_process_pause() {
        let _liveness = exclusive();
        let slow = register_probe("slow_probe", {
            Arc::new(|_| {
                std::thread::sleep(Duration::from_millis(600));
                None
            })
        });
        let stuck = register_probe("stuck_component", Arc::new(|_| Some("stuck")));
        let (deadline, _exits) = counting_deadline(Duration::from_secs(30));
        let (stopped_tx, stopped_rx) = mpsc::channel();
        let supervisor = Supervisor::start(
            None,
            Bounds {
                stall: Duration::from_millis(500),
                critical: Duration::from_secs(1),
                ceiling: Duration::from_secs(1),
                load: load_of(0.0),
                sample: Duration::from_millis(50),
            },
            deadline,
            move || {
                let _ = stopped_tx.send(());
            },
        )
        .unwrap();
        stopped_rx
            .recv_timeout(Duration::from_secs(15))
            .expect("a wedge seen on two consecutive samples must stop despite a slow probe");
        drop(supervisor);
        drop(stuck);
        drop(slow);
    }

    #[test]
    fn supervisor_started_before_global_subscriber_still_emits_logs() {
        const CHILD: &str = "YCODING_TEST_LATE_GLOBAL_SUBSCRIBER";
        if std::env::var_os(CHILD).is_some() {
            let _liveness = exclusive();
            let probe = register_probe("late_sub_probe", Arc::new(|_| Some("stalled")));
            let (deadline, _exits) = counting_deadline(Duration::from_secs(30));
            let supervisor = Supervisor::start(
                None,
                Bounds {
                    stall: Duration::from_millis(20),
                    critical: Duration::from_secs(60),
                    ceiling: Duration::from_secs(60),
                    load: load_of(0.0),
                    sample: Duration::from_millis(10),
                },
                deadline,
                || {},
            )
            .unwrap();
            let logs = Logs::default();
            let writer = logs.clone();
            tracing::subscriber::set_global_default(
                tracing_subscriber::fmt()
                    .with_ansi(false)
                    .with_writer(move || writer.clone())
                    .finish(),
            )
            .unwrap();
            let waited = Instant::now();
            while logs.lines("runtime component stalled").is_empty()
                && waited.elapsed() < Duration::from_secs(5)
            {
                std::thread::sleep(Duration::from_millis(15));
            }
            drop(supervisor);
            drop(probe);
            assert!(
                !logs.lines("runtime component stalled").is_empty(),
                "liveness supervisor dropped logs emitted after global subscriber installation"
            );
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "liveness::tests::supervisor_started_before_global_subscriber_still_emits_logs",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "child failed ({:?}):\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
