use serde_json::{Value, json};
use std::{
    io,
    sync::{
        Mutex, PoisonError,
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const INTERVAL: Duration = Duration::from_secs(30);
const LIMIT: u8 = 120;

pub struct Scalar {
    pub rss_bytes: Option<u64>,
    pub rss_status: &'static str,
    pub peak_rss_bytes: Option<u64>,
    pub peak_rss_status: &'static str,
    pub footprint_bytes: Option<u64>,
    pub footprint_status: &'static str,
}

impl Scalar {
    pub fn sample() -> Self {
        Self::from_readings(current_rss(), peak_rss(), phys_footprint())
    }

    fn from_readings(rss: Reading, peak: Reading, footprint: Reading) -> Self {
        let (rss_bytes, rss_status) = match rss {
            Reading::Available(value) => (Some(value), "available"),
            Reading::Unsupported => (None, "unsupported"),
            Reading::Unavailable(_) => (None, "unavailable"),
            Reading::Error(_) => (None, "error"),
        };
        let (peak_rss_bytes, peak_rss_status) = match peak {
            Reading::Available(value) => (Some(value), "available"),
            Reading::Unsupported => (None, "unsupported"),
            Reading::Unavailable(_) => (None, "unavailable"),
            Reading::Error(_) => (None, "error"),
        };
        let (footprint_bytes, footprint_status) = match footprint {
            Reading::Available(value) => (Some(value), "available"),
            Reading::Unsupported => (None, "unsupported"),
            Reading::Unavailable(_) => (None, "unavailable"),
            Reading::Error(_) => (None, "error"),
        };
        Self {
            rss_bytes,
            rss_status,
            peak_rss_bytes,
            peak_rss_status,
            footprint_bytes,
            footprint_status,
        }
    }
}

#[derive(Default)]
pub struct Telemetry {
    high_water_rss: Option<u64>,
    last_info_rss: Option<u64>,
    last_transition_rss: Option<u64>,
    last_cpu: Option<(Instant, u64)>,
    sampled: bool,
}

impl Telemetry {
    pub fn sample(
        &mut self,
        bound_locations: usize,
        standalone_locations: usize,
        full_locations: usize,
        active_generations: usize,
    ) {
        self.record(
            (bound_locations, standalone_locations, full_locations),
            active_generations,
            RuntimeSample::read(),
        );
    }

    fn record(
        &mut self,
        locations: (usize, usize, usize),
        active_generations: usize,
        sample: RuntimeSample,
    ) {
        let (bound_locations, standalone_locations, full_locations) = locations;
        let footprint = phys_footprint();
        let memory = Scalar::from_readings(sample.rss, sample.resources.peak_rss, footprint);
        use ycoding_store::analytics::operations::{Metric, Outcome, record, record_workload};
        let workload = memory_workload(full_locations, active_generations);
        if let Some(bytes) = memory.footprint_bytes {
            record_workload(
                Metric::RuntimeFootprintBytes,
                bytes,
                Outcome::Ok,
                workload,
                0,
            );
        }
        if let Some(threads) = sample.resources.threads {
            record(Metric::RuntimeThreads, threads, Outcome::Ok);
        }
        record(
            Metric::RetiringWorkers,
            crate::exec::retiring_workers() as u64,
            Outcome::Ok,
        );
        if let Some((descriptors, sockets)) = sample.resources.descriptors {
            record(Metric::RuntimeDescriptors, descriptors, Outcome::Ok);
            record(Metric::RuntimeSockets, sockets, Outcome::Ok);
        }
        if let Some(pool) = crate::exec::CorePool::global() {
            let state = pool.diagnostics();
            record(
                Metric::CoreActiveTasks,
                state.active_tasks as u64,
                Outcome::Ok,
            );
            record(
                Metric::CoreQueuedJobs,
                state.queue_depths.iter().sum::<usize>() as u64,
                Outcome::Ok,
            );
        }
        if let Some(pool) = crate::exec::ReadPool::global() {
            let state = pool.diagnostics();
            record(
                Metric::ReadActiveTasks,
                state.active_tasks as u64,
                Outcome::Ok,
            );
            record(
                Metric::ReadQueuedJobs,
                state.queue_depths.iter().sum::<usize>() as u64,
                Outcome::Ok,
            );
        }
        let blocking = crate::exec::blocking_diagnostics();
        let read_blocking = crate::exec::read_blocking_diagnostics();
        record(
            Metric::BlockingActiveWorkers,
            blocking
                .active_workers
                .saturating_add(read_blocking.active_workers) as u64,
            Outcome::Ok,
        );
        record(
            Metric::BlockingQueuedJobs,
            blocking
                .queued_jobs
                .saturating_add(read_blocking.queued_jobs) as u64,
            Outcome::Ok,
        );
        if let Some(rss) = memory.rss_bytes {
            record_workload(Metric::RuntimeRssBytes, rss, Outcome::Ok, workload, 0);
            match self.last_transition_rss {
                None => self.last_transition_rss = Some(rss),
                Some(last) if rss.abs_diff(last) >= 64 * 1024 * 1024 => {
                    record(Metric::MemoryTransition, 1, Outcome::Ok);
                    self.last_transition_rss = Some(rss);
                }
                _ => {}
            }
        }
        let now = Instant::now();
        if let Reading::Available(cpu) = sample.resources.cpu_micros {
            if let Some((previous_time, previous_cpu)) = self.last_cpu
                && let Some(rate) =
                    cpu_micros_per_minute(previous_cpu, cpu, now.duration_since(previous_time))
            {
                record_workload(Metric::RuntimeCpuMicros, rate, Outcome::Ok, workload, 0);
            }
            self.last_cpu = Some((now, cpu));
        } else {
            self.last_cpu = None;
        }
        let timestamp_ms = sample.timestamp_ms;
        let mut runtime_memory = sample.value();
        if let Some(metric) = footprint_metric(footprint) {
            runtime_memory["footprint"] = metric;
        }
        let info = !self.sampled
            || memory.rss_bytes.is_some_and(|rss| {
                self.high_water_rss.is_none_or(|high| rss > high)
                    || self
                        .last_info_rss
                        .is_none_or(|last| rss.abs_diff(last) >= 64 * 1024 * 1024)
            });
        self.sampled = true;
        if let Some(rss) = memory.rss_bytes {
            self.high_water_rss = Some(self.high_water_rss.map_or(rss, |high| high.max(rss)));
            if info {
                self.last_info_rss = Some(rss);
            }
        }
        if info {
            tracing::info!(component = "memory", rss_bytes = memory.rss_bytes,
                rss_status = memory.rss_status, peak_rss_bytes = memory.peak_rss_bytes,
                peak_rss_status = memory.peak_rss_status, footprint_bytes = memory.footprint_bytes,
                footprint_status = memory.footprint_status, heap_status = "unsupported",
                external_status = "unsupported", array_buffers_status = "unsupported",
                built_services_status = "unsupported", timestamp_ms, active_generations,
                runtime_memory = %runtime_memory,
                high_water_rss_bytes = self.high_water_rss, bound_locations, standalone_locations, full_locations,
                loaded_locations = bound_locations + standalone_locations, "runtime memory telemetry");
        } else {
            tracing::debug!(component = "memory", rss_bytes = memory.rss_bytes,
                rss_status = memory.rss_status, peak_rss_bytes = memory.peak_rss_bytes,
                peak_rss_status = memory.peak_rss_status, footprint_bytes = memory.footprint_bytes,
                footprint_status = memory.footprint_status, heap_status = "unsupported",
                external_status = "unsupported", array_buffers_status = "unsupported",
                built_services_status = "unsupported", timestamp_ms, active_generations,
                runtime_memory = %runtime_memory,
                high_water_rss_bytes = self.high_water_rss, bound_locations, standalone_locations, full_locations,
                loaded_locations = bound_locations + standalone_locations, "runtime memory telemetry");
        }
    }
}

fn memory_workload(full_locations: usize, active_generations: usize) -> u16 {
    1 + full_locations.min(6) as u16 + 7 * active_generations.min(3) as u16
}

static CPU_BASELINE: Mutex<Option<(Instant, u64)>> = Mutex::new(None);

pub fn resident_bytes() -> Option<u64> {
    match current_rss() {
        Reading::Available(bytes) => Some(bytes),
        _ => None,
    }
}

pub fn cpu_percent_since_last_reading() -> Option<f64> {
    let mut baseline = CPU_BASELINE.lock().unwrap_or_else(PoisonError::into_inner);
    let Reading::Available(used) = resource_summary().cpu_micros else {
        return None;
    };
    let now = Instant::now();
    let (then, before) = baseline.replace((now, used))?;
    cpu_percent(before, used, now.duration_since(then))
}

fn cpu_percent(before: u64, used: u64, elapsed: Duration) -> Option<f64> {
    let spent = Duration::from_micros(used.checked_sub(before)?);
    (!elapsed.is_zero()).then_some(100.0 * spent.as_secs_f64() / elapsed.as_secs_f64())
}

fn cpu_micros_per_minute(previous: u64, current: u64, elapsed: Duration) -> Option<u64> {
    if !(Duration::from_secs(45)..=Duration::from_secs(90)).contains(&elapsed) {
        return None;
    }
    let delta = current.checked_sub(previous)?;
    let normalized = u128::from(delta).checked_mul(60_000_000)? / elapsed.as_micros();
    u64::try_from(normalized).ok()
}

pub struct Sampler {
    stop: Option<Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

pub fn start(enabled: bool) -> io::Result<Sampler> {
    start_with(enabled, collect, emit, wait)
}

fn start_with(
    enabled: bool,
    mut collect: impl FnMut() -> Value + Send + 'static,
    mut emit: impl FnMut(u8, Value) + Send + 'static,
    mut wait: impl FnMut(&Receiver<()>, Duration) -> bool + Send + 'static,
) -> io::Result<Sampler> {
    if !enabled {
        return Ok(Sampler {
            stop: None,
            worker: None,
        });
    }
    let (stop, stopped) = mpsc::channel();
    let (ready, initialized) = mpsc::sync_channel(1);
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    let worker = thread::Builder::new()
        .name("ycoding-memory".into())
        .spawn(move || {
            tracing::dispatcher::with_default(&dispatch, || {
                for sequence in 1..=LIMIT {
                    if sequence > 1 && !wait(&stopped, INTERVAL) {
                        return;
                    }
                    if !matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                        return;
                    }
                    emit(sequence, collect());
                    if sequence == 1 {
                        let _ = ready.send(());
                    }
                }
            });
        })?;
    let mut sampler = Sampler {
        stop: Some(stop),
        worker: Some(worker),
    };
    if initialized.recv().is_err() {
        sampler.close()?;
        return Err(io::Error::other("memory sampler did not initialize"));
    }
    Ok(sampler)
}

impl Sampler {
    pub fn close(&mut self) -> io::Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.worker.take().map_or(Ok(()), |worker| {
            worker
                .join()
                .map_err(|_| io::Error::other("memory sampler worker failed"))
        })
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn wait(stopped: &Receiver<()>, interval: Duration) -> bool {
    matches!(
        stopped.recv_timeout(interval),
        Err(mpsc::RecvTimeoutError::Timeout)
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reading {
    Available(u64),
    Unsupported,
    Unavailable(&'static str),
    Error(&'static str),
}

fn bytes(value: u64, scale: u64) -> Reading {
    match value.checked_mul(scale) {
        Some(0) => Reading::Unavailable("not-reported"),
        Some(value) => Reading::Available(value),
        None => Reading::Error("invalid-reading"),
    }
}

fn metric(reading: Reading, source: &str, basis: &str, unit: &str) -> Value {
    let mut value = json!({ "source": source, "basis": basis, "unit": unit });
    match reading {
        Reading::Available(number) => {
            value["status"] = json!("available");
            value["value"] = json!(number);
        }
        Reading::Unsupported => {
            value["status"] = json!("unsupported");
            value["reason"] = json!("api-unavailable");
        }
        Reading::Unavailable(reason) | Reading::Error(reason) => {
            value["status"] = json!(if matches!(reading, Reading::Error(_)) {
                "error"
            } else {
                "unavailable"
            });
            value["reason"] = json!(reason);
        }
    }
    value
}

#[derive(Clone, Copy)]
struct ResourceSummary {
    threads: Option<u64>,
    descriptors: Option<(u64, u64)>,
    peak_rss: Reading,
    minor_faults: Reading,
    major_faults: Reading,
    cpu_micros: Reading,
}

impl ResourceSummary {
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    fn from_raw(
        peak_rss: std::ffi::c_long,
        minor_faults: std::ffi::c_long,
        major_faults: std::ffi::c_long,
    ) -> Self {
        Self {
            threads: None,
            descriptors: None,
            peak_rss: peak_bytes(peak_rss),
            minor_faults: counter(minor_faults),
            major_faults: counter(major_faults),
            cpu_micros: Reading::Unsupported,
        }
    }

    fn unavailable(reading: Reading) -> Self {
        Self {
            threads: None,
            descriptors: None,
            peak_rss: reading,
            minor_faults: reading,
            major_faults: reading,
            cpu_micros: reading,
        }
    }
}

struct RuntimeSample {
    timestamp_ms: Option<u64>,
    rss: Reading,
    resources: ResourceSummary,
}

impl RuntimeSample {
    fn read() -> Self {
        #[cfg(target_os = "macos")]
        let (rss, resources) = {
            let mut resources = resource_summary();
            let (rss, threads) = task_info();
            resources.threads = threads;
            resources.descriptors = descriptor_counts();
            (rss, resources)
        };
        #[cfg(not(target_os = "macos"))]
        let (rss, resources) = (current_rss(), resource_summary());
        Self {
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|duration| duration.as_millis().try_into().ok()),
            rss,
            resources,
        }
    }

    fn value(self) -> Value {
        let rss_source = if cfg!(target_os = "linux") {
            "/proc/self/status:VmRSS"
        } else if cfg!(target_os = "macos") {
            "proc_pidinfo:pti_resident_size"
        } else {
            "none"
        };
        let native = cfg!(any(target_os = "linux", target_os = "macos"));
        let mut value = json!({
            "timestampMs": self.timestamp_ms,
            "timestampStatus": if self.timestamp_ms.is_some() { "available" } else { "unavailable" },
            "runtime": { "name": "rust", "version": "unknown", "platform": std::env::consts::OS },
            "rss": metric(self.rss, rss_source, "current", "bytes"),
            "peakRss": metric(self.resources.peak_rss, if native { "getrusage(RUSAGE_SELF).ru_maxrss" } else { "none" }, "process-lifetime-peak", "bytes"),
            "commit": {
                "current": metric(Reading::Unsupported, "none", "current", "bytes"),
                "peak": metric(Reading::Unsupported, "none", "process-lifetime-peak", "bytes"),
            },
            "pageFaults": {
                "minor": metric(self.resources.minor_faults, if native { "getrusage(RUSAGE_SELF).ru_minflt" } else { "none" }, "process-lifetime-counter", "count"),
                "major": metric(self.resources.major_faults, if native { "getrusage(RUSAGE_SELF).ru_majflt" } else { "none" }, "process-lifetime-counter", "count"),
            },
            "heap": {
                "size": metric(Reading::Unsupported, "none", "current", "bytes"),
                "capacity": metric(Reading::Unsupported, "none", "current", "bytes"),
                "external": metric(Reading::Unsupported, "none", "current", "bytes"),
            },
            "nativeAllocations": metric(Reading::Unavailable("not-measured"), "none", "unverified", "bytes"),
            "allocatorRetained": metric(Reading::Unavailable("not-measured"), "none", "unverified", "bytes"),
        });
        if let Some(threads) = self.resources.threads {
            value["threads"] = threads.into();
        }
        if let Some((descriptors, sockets)) = self.resources.descriptors {
            value["descriptors"] = descriptors.into();
            value["sockets"] = sockets.into();
        }
        value
    }
}

fn collect() -> Value {
    RuntimeSample::read().value()
}

fn emit(sequence: u8, sample: Value) {
    tracing::debug!(component = "memory", role = "server", sequence, sample = %sample, "memory sample");
}

#[cfg(target_os = "linux")]
fn current_rss() -> Reading {
    use std::io::Read;
    let mut contents = Vec::new();
    let result = std::fs::File::open("/proc/self/status")
        .and_then(|file| file.take(65_537).read_to_end(&mut contents));
    if result.is_err() {
        return Reading::Error("read-failed");
    }
    if contents.len() > 65_536 {
        return Reading::Error("invalid-reading");
    }
    match std::str::from_utf8(&contents) {
        Ok(status) => proc_rss(status),
        Err(_) => Reading::Error("invalid-reading"),
    }
}

#[cfg(target_os = "macos")]
fn current_rss() -> Reading {
    task_info().0
}

#[cfg(target_os = "macos")]
fn task_info() -> (Reading, Option<u64>) {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let bytes = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidinfo(
            std::process::id() as libc::c_int,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            bytes,
        )
    };
    if read != bytes {
        return (Reading::Error("read-failed"), None);
    }
    let info = unsafe { info.assume_init() };
    (
        Reading::Available(info.pti_resident_size),
        info.pti_threadnum.try_into().ok(),
    )
}

#[cfg(target_os = "macos")]
fn descriptor_counts() -> Option<(u64, u64)> {
    let mut entries = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0
        };
        4097
    ];
    let bytes = std::mem::size_of_val(entries.as_slice()) as i32;
    let read = unsafe {
        libc::proc_pidinfo(
            std::process::id() as i32,
            libc::PROC_PIDLISTFDS,
            0,
            entries.as_mut_ptr().cast(),
            bytes,
        )
    };
    if read <= 0 || read >= bytes || read % libc::PROC_PIDLISTFD_SIZE != 0 {
        return None;
    }
    let count = (read / libc::PROC_PIDLISTFD_SIZE) as usize;
    let sockets = entries[..count]
        .iter()
        .filter(|entry| entry.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32)
        .count();
    Some((count as u64, sockets as u64))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn current_rss() -> Reading {
    Reading::Unsupported
}

#[cfg(target_os = "macos")]
fn phys_footprint() -> Reading {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::uninit();
    let status = unsafe {
        libc::proc_pid_rusage(
            std::process::id() as libc::c_int,
            libc::RUSAGE_INFO_V4,
            info.as_mut_ptr().cast(),
        )
    };
    if status != 0 {
        return Reading::Error("read-failed");
    }
    bytes(unsafe { info.assume_init() }.ri_phys_footprint, 1)
}

#[cfg(not(target_os = "macos"))]
fn phys_footprint() -> Reading {
    Reading::Unsupported
}

fn footprint_metric(reading: Reading) -> Option<Value> {
    (!matches!(reading, Reading::Unsupported)).then(|| {
        metric(
            reading,
            "proc_pid_rusage:ri_phys_footprint",
            "current",
            "bytes",
        )
    })
}

#[cfg(any(target_os = "linux", test))]
fn proc_rss(status: &str) -> Reading {
    let Some(line) = status.lines().find_map(|line| line.strip_prefix("VmRSS:")) else {
        return Reading::Unavailable("no-reading");
    };
    let mut fields = line.split_whitespace();
    let Some(value) = fields.next().and_then(|value| value.parse::<u64>().ok()) else {
        return Reading::Error("invalid-reading");
    };
    if fields.next() != Some("kB") || fields.next().is_some() {
        return Reading::Error("invalid-reading");
    }
    bytes(value, 1024)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn read_usage() -> Result<libc::rusage, Reading> {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return Err(Reading::Error("read-failed"));
    }
    Ok(usage)
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn counter(value: std::ffi::c_long) -> Reading {
    u64::try_from(value).map_or(Reading::Error("invalid-reading"), Reading::Available)
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn peak_bytes(value: std::ffi::c_long) -> Reading {
    match counter(value) {
        Reading::Available(value) => bytes(value, if cfg!(target_os = "macos") { 1 } else { 1024 }),
        reading => reading,
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn resource_summary() -> ResourceSummary {
    match read_usage() {
        Ok(usage) => {
            let mut summary =
                ResourceSummary::from_raw(usage.ru_maxrss, usage.ru_minflt, usage.ru_majflt);
            let micros = |time: libc::timeval| {
                u64::try_from(time.tv_sec)
                    .ok()?
                    .checked_mul(1_000_000)?
                    .checked_add(u64::try_from(time.tv_usec).ok()?)
            };
            summary.cpu_micros = micros(usage.ru_utime)
                .and_then(|user| micros(usage.ru_stime).and_then(|system| user.checked_add(system)))
                .map_or(Reading::Error("invalid-reading"), Reading::Available);
            summary
        }
        Err(reading) => ResourceSummary::unavailable(reading),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn resource_summary() -> ResourceSummary {
    ResourceSummary::unavailable(Reading::Unsupported)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn peak_rss() -> Reading {
    match read_usage() {
        Ok(usage) => peak_bytes(usage.ru_maxrss),
        Err(reading) => reading,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn peak_rss() -> Reading {
    Reading::Unsupported
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod footprint_tests {
    use super::*;

    #[test]
    fn unsupported_footprint_is_omitted() {
        assert_eq!(footprint_metric(Reading::Unsupported), None);
        let memory = Scalar::from_readings(
            Reading::Available(1),
            Reading::Available(2),
            Reading::Unsupported,
        );
        assert_eq!(memory.footprint_bytes, None);
        assert_eq!(memory.footprint_status, "unsupported");
    }

    #[test]
    fn measured_footprint_keeps_source_basis_and_value() {
        assert_eq!(
            footprint_metric(Reading::Available(4096)),
            Some(json!({
                "value": 4096, "status": "available", "source": "proc_pid_rusage:ri_phys_footprint",
                "basis": "current", "unit": "bytes",
            }))
        );
        assert_eq!(
            footprint_metric(Reading::Error("read-failed")).unwrap()["reason"],
            "read-failed"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_reports_resident_size_and_physical_footprint() {
        let _sockets = std::os::unix::net::UnixStream::pair().unwrap();
        let memory = Scalar::sample();
        assert_eq!(memory.rss_status, "available");
        assert!(memory.rss_bytes.is_some_and(|rss| rss > 0));
        assert_eq!(memory.footprint_status, "available");
        assert!(
            memory
                .footprint_bytes
                .is_some_and(|footprint| footprint > 0)
        );
        let value = RuntimeSample::read().value();
        assert_eq!(value["rss"]["source"], "proc_pidinfo:pti_resident_size");
        assert_eq!(value["rss"]["status"], "available");
        assert!(value["threads"].as_u64().unwrap() > 0);
        let sockets = value["sockets"].as_u64().unwrap();
        assert!(sockets > 0 && sockets <= value["descriptors"].as_u64().unwrap());
        let footprint = footprint_metric(phys_footprint()).unwrap();
        assert_eq!(footprint["source"], "proc_pid_rusage:ri_phys_footprint");
        assert_eq!(footprint["status"], "available");
    }
}
