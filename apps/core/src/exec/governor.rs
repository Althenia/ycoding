use super::budgets::{KIB, MIB, TOTAL_MANAGED_HARD_BYTES};
use arc_swap::ArcSwap;
use std::cell::Cell;
use std::sync::{
    Arc, LazyLock, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

pub const RELATIVE_PRIORITY_WEIGHTS: [u8; 6] = [32, 16, 12, 6, 2, 1];

pub const PROTECTED_CONTROL_SLOTS: usize = 2;
pub const INTERACTIVE_READ_SLOTS_MIN: usize = 2;
pub const INTERACTIVE_READ_SLOTS_MAX: usize = 4;
pub const GENERAL_BLOCKING_JOBS_MIN: usize = 4;
pub const GENERAL_BLOCKING_JOBS_MAX: usize = 8;

pub const PRESSURE_ELEVATED_PCT: u8 = 70;
pub const PRESSURE_HIGH_PCT: u8 = 85;
pub const PRESSURE_CRITICAL_PCT: u8 = 95;

pub const NORMAL_CONFIRM_SAMPLES: u8 = 3;
pub const PERMIT_RESTORE_STABLE: Duration = Duration::from_secs(15);
pub const PERMIT_RESTORE_STEP: Duration = Duration::from_secs(5);
pub const CACHE_REGROWTH_DELAY: Duration = Duration::from_secs(30);

pub const IDLE_ACTOR_TTL: Duration = Duration::from_secs(30);
pub const HEAVY_LOCATION_TTL: Duration = Duration::from_secs(120);
pub const LIGHT_METADATA_TTL: Duration = Duration::from_secs(600);
pub const IDLE_CONNECTION_TTL: Duration = Duration::from_secs(60);

pub const STARVATION_FLOOR_IDLE: Duration = Duration::from_millis(20);
pub const STARVATION_FLOOR_PRESSURE: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Idle,
    Interactive,
    Active,
    Burst,
    Pressure,
    Recovery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PressureBand {
    Normal,
    Elevated,
    High,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OsPressure {
    Normal,
    Warning,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchPolicy {
    pub projection_records: usize,
    pub analytics_facts: usize,
    pub cleanup_candidates: usize,
    pub invalidations: usize,
    pub rebuild_rows: usize,
    pub max_bytes: usize,
    pub max_slice: Duration,
}

impl Default for BatchPolicy {
    fn default() -> Self {
        Self::PILOT
    }
}

impl BatchPolicy {
    pub const PILOT: Self = Self {
        projection_records: 128,
        analytics_facts: 512,
        cleanup_candidates: 64,
        invalidations: 128,
        rebuild_rows: 256,
        max_bytes: 256 * KIB as usize,
        max_slice: Duration::from_millis(2),
    };

    pub const fn under_pressure(self) -> Self {
        Self {
            projection_records: self.projection_records / 2,
            analytics_facts: self.analytics_facts / 2,
            cleanup_candidates: self.cleanup_candidates / 2,
            invalidations: self.invalidations / 2,
            rebuild_rows: self.rebuild_rows / 2,
            max_bytes: self.max_bytes / 2,
            max_slice: Duration::from_millis(1),
        }
    }

    pub const fn starvation_slice(self) -> Self {
        Self {
            projection_records: 16,
            analytics_facts: 32,
            cleanup_candidates: 8,
            invalidations: 16,
            rebuild_rows: 32,
            max_bytes: 64 * KIB as usize,
            max_slice: Duration::from_millis(1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetirementPolicy {
    pub idle_actor: Duration,
    pub heavy_location: Duration,
    pub light_metadata: Duration,
    pub idle_connection: Duration,
}

impl Default for RetirementPolicy {
    fn default() -> Self {
        Self::NORMAL
    }
}

impl RetirementPolicy {
    pub const NORMAL: Self = Self {
        idle_actor: IDLE_ACTOR_TTL,
        heavy_location: HEAVY_LOCATION_TTL,
        light_metadata: LIGHT_METADATA_TTL,
        idle_connection: IDLE_CONNECTION_TTL,
    };

    pub const fn for_pressure(band: PressureBand) -> Self {
        match band {
            PressureBand::Normal => Self::NORMAL,
            PressureBand::Elevated => Self {
                idle_actor: Duration::from_secs(15),
                heavy_location: Duration::from_secs(45),
                light_metadata: Duration::from_secs(180),
                idle_connection: Duration::from_secs(30),
            },
            PressureBand::High => Self {
                idle_actor: Duration::from_secs(5),
                heavy_location: Duration::from_secs(10),
                light_metadata: Duration::from_secs(60),
                idle_connection: Duration::from_secs(10),
            },
            PressureBand::Critical => Self {
                idle_actor: Duration::ZERO,
                heavy_location: Duration::ZERO,
                light_metadata: Duration::ZERO,
                idle_connection: Duration::ZERO,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeSample {
    pub managed_bytes: u64,
    pub managed_capacity: u64,
    pub os_pressure: OsPressure,
    pub active_sessions: usize,
    pub interactive_control: bool,
    pub burst_demand: bool,
    pub cpu_headroom_pct: u8,
    pub queue_age_ms: u64,
    pub scheduling_delay_ms: u64,
    pub interactive_latency_ms: u64,
    pub projection_lag: u64,
}

impl Default for GaugeSample {
    fn default() -> Self {
        Self {
            managed_bytes: 0,
            managed_capacity: TOTAL_MANAGED_HARD_BYTES,
            os_pressure: OsPressure::Normal,
            active_sessions: 0,
            interactive_control: false,
            burst_demand: false,
            cpu_headroom_pct: 100,
            queue_age_ms: 0,
            scheduling_delay_ms: 0,
            interactive_latency_ms: 0,
            projection_lag: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicySnapshot {
    pub revision: u64,
    pub mode: Mode,
    pub pressure: PressureBand,
    pub managed_memory_target_bytes: u64,
    pub optional_cpu_permits: usize,
    pub max_optional_cpu_permits: usize,
    pub protected_control_slots: usize,
    pub interactive_read_slots: usize,
    pub general_blocking_jobs: usize,
    pub cache_regrowth_allowed: bool,
    pub batch: BatchPolicy,
    pub retirement: RetirementPolicy,
}

impl PolicySnapshot {
    pub fn initial(available_cores: usize) -> Self {
        let max_permits = default_optional_permits(available_cores);
        Self {
            revision: 0,
            mode: Mode::Idle,
            pressure: PressureBand::Normal,
            managed_memory_target_bytes: 28 * MIB,
            optional_cpu_permits: 0,
            max_optional_cpu_permits: max_permits,
            protected_control_slots: PROTECTED_CONTROL_SLOTS,
            interactive_read_slots: available_cores
                .clamp(INTERACTIVE_READ_SLOTS_MIN, INTERACTIVE_READ_SLOTS_MAX),
            general_blocking_jobs: available_cores
                .clamp(GENERAL_BLOCKING_JOBS_MIN, GENERAL_BLOCKING_JOBS_MAX),
            cache_regrowth_allowed: true,
            batch: BatchPolicy::PILOT,
            retirement: RetirementPolicy::NORMAL,
        }
    }
}

pub fn default_optional_permits(available_cores: usize) -> usize {
    (available_cores / 4).clamp(1, 3)
}

pub fn classify_pressure(sample: &GaugeSample) -> PressureBand {
    let capacity = sample.managed_capacity.max(1);
    let pct = sample
        .managed_bytes
        .saturating_mul(100)
        .checked_div(capacity)
        .unwrap_or(100)
        .min(100) as u8;
    let memory_band = if pct >= PRESSURE_CRITICAL_PCT {
        PressureBand::Critical
    } else if pct >= PRESSURE_HIGH_PCT {
        PressureBand::High
    } else if pct >= PRESSURE_ELEVATED_PCT {
        PressureBand::Elevated
    } else {
        PressureBand::Normal
    };
    let os_band = match sample.os_pressure {
        OsPressure::Normal => PressureBand::Normal,
        OsPressure::Warning => PressureBand::High,
        OsPressure::Critical => PressureBand::Critical,
    };
    let latency_band = if sample.queue_age_ms >= 500
        || sample.scheduling_delay_ms >= 250
        || sample.interactive_latency_ms >= 250
    {
        PressureBand::High
    } else if sample.queue_age_ms >= 100
        || sample.scheduling_delay_ms >= 50
        || sample.interactive_latency_ms >= 50
        || sample.projection_lag >= 2048
    {
        PressureBand::Elevated
    } else {
        PressureBand::Normal
    };
    memory_band.max(os_band).max(latency_band)
}

struct GovernorState {
    revision: u64,
    mode: Mode,
    pressure: PressureBand,
    normal_streak: u8,
    stable_since: Option<Instant>,
    last_permit_restore: Option<Instant>,
    pressure_exited_at: Option<Instant>,
    current_permits: usize,
    current_target_bytes: u64,
    max_permits: usize,
    available_cores: usize,
}

impl GovernorState {
    fn new(available_cores: usize) -> Self {
        Self {
            revision: 0,
            mode: Mode::Idle,
            pressure: PressureBand::Normal,
            normal_streak: NORMAL_CONFIRM_SAMPLES,
            stable_since: None,
            last_permit_restore: None,
            pressure_exited_at: None,
            current_permits: 0,
            current_target_bytes: 28 * MIB,
            max_permits: default_optional_permits(available_cores),
            available_cores,
        }
    }

    fn snapshot(&self, now: Instant) -> PolicySnapshot {
        let cache_regrowth_allowed = self
            .pressure_exited_at
            .is_none_or(|exited| now.saturating_duration_since(exited) >= CACHE_REGROWTH_DELAY);
        PolicySnapshot {
            revision: self.revision,
            mode: self.mode,
            pressure: self.pressure,
            managed_memory_target_bytes: self.current_target_bytes,
            optional_cpu_permits: self.current_permits,
            max_optional_cpu_permits: self.max_permits,
            protected_control_slots: PROTECTED_CONTROL_SLOTS,
            interactive_read_slots: self
                .available_cores
                .clamp(INTERACTIVE_READ_SLOTS_MIN, INTERACTIVE_READ_SLOTS_MAX),
            general_blocking_jobs: self
                .available_cores
                .clamp(GENERAL_BLOCKING_JOBS_MIN, GENERAL_BLOCKING_JOBS_MAX),
            cache_regrowth_allowed,
            batch: if self.pressure >= PressureBand::High {
                BatchPolicy::PILOT.under_pressure()
            } else {
                BatchPolicy::PILOT
            },
            retirement: RetirementPolicy::for_pressure(self.pressure),
        }
    }

    fn evaluate(&mut self, sample: GaugeSample, now: Instant) -> PolicySnapshot {
        let observed = classify_pressure(&sample);
        let was_pressured = self.pressure != PressureBand::Normal || self.mode == Mode::Pressure;

        if observed >= PressureBand::High {
            self.pressure = observed;
            self.normal_streak = 0;
            self.stable_since = None;
            self.pressure_exited_at = None;
            self.mode = Mode::Pressure;
            self.current_permits = if observed == PressureBand::Critical {
                0
            } else {
                self.current_permits.min(1)
            };
            self.current_target_bytes = 48 * MIB;
            self.revision = self.revision.saturating_add(1);
            return self.snapshot(now);
        }

        if observed == PressureBand::Elevated {
            self.pressure = PressureBand::Elevated;
            self.normal_streak = 0;
            self.stable_since = None;
            self.pressure_exited_at = None;
            self.mode = Mode::Pressure;
            self.current_permits = self.current_permits.min(1);
            self.current_target_bytes = 48 * MIB;
            self.revision = self.revision.saturating_add(1);
            return self.snapshot(now);
        }

        if was_pressured {
            self.normal_streak = self.normal_streak.saturating_add(1);
            if self.normal_streak < NORMAL_CONFIRM_SAMPLES {
                self.revision = self.revision.saturating_add(1);
                return self.snapshot(now);
            }
            self.pressure = PressureBand::Normal;
            self.stable_since = Some(now);
            self.last_permit_restore = Some(now);
            self.pressure_exited_at = Some(now);
            self.mode = Mode::Recovery;
        }

        let desired = if sample.interactive_control {
            (Mode::Interactive, 64 * MIB, 1usize.min(self.max_permits))
        } else if sample.active_sessions == 0 && !sample.burst_demand {
            (Mode::Idle, 28 * MIB, 0)
        } else if sample.burst_demand
            && sample.cpu_headroom_pct >= 35
            && sample.interactive_latency_ms < 25
            && sample.queue_age_ms < 25
        {
            (Mode::Burst, 152 * MIB, 3usize.min(self.max_permits))
        } else {
            (Mode::Active, 96 * MIB, 2usize.min(self.max_permits))
        };

        let in_recovery = self.mode == Mode::Recovery;
        let cache_regrowth_allowed = self
            .pressure_exited_at
            .is_none_or(|exited| now.saturating_duration_since(exited) >= CACHE_REGROWTH_DELAY);

        let next_permits = if desired.2 <= self.current_permits {
            desired.2
        } else if in_recovery {
            let stable_ok = self
                .stable_since
                .is_some_and(|since| now.saturating_duration_since(since) >= PERMIT_RESTORE_STABLE);
            let step_ok = self
                .last_permit_restore
                .is_none_or(|last| now.saturating_duration_since(last) >= PERMIT_RESTORE_STEP);
            if stable_ok && step_ok {
                self.last_permit_restore = Some(now);
                (self.current_permits + 1).min(desired.2)
            } else {
                self.current_permits
            }
        } else {
            desired.2
        };

        let next_target = if desired.1 > self.current_target_bytes && !cache_regrowth_allowed {
            self.current_target_bytes
        } else {
            desired.1
        };

        self.current_permits = next_permits;
        self.current_target_bytes = next_target;
        self.mode = if in_recovery && (next_permits < desired.2 || !cache_regrowth_allowed) {
            Mode::Recovery
        } else {
            desired.0
        };
        if self.mode != Mode::Recovery {
            self.pressure_exited_at = None;
            self.stable_since = None;
        }
        self.revision = self.revision.saturating_add(1);
        self.snapshot(now)
    }

    fn signal_control_input(&mut self, now: Instant) -> PolicySnapshot {
        if self.pressure == PressureBand::Normal {
            if self.mode != Mode::Recovery {
                self.mode = Mode::Interactive;
            }
            let prev_permits = self.current_permits;
            self.current_permits = self.current_permits.min(1);
            if self.mode == Mode::Recovery && self.current_permits < prev_permits {
                self.last_permit_restore = Some(now);
            }
            if self.current_target_bytes > 64 * MIB {
                self.current_target_bytes = 64 * MIB;
            }
        } else {
            self.current_permits = 0;
        }
        self.revision = self.revision.saturating_add(1);
        self.snapshot(now)
    }

    fn signal_critical_pressure(&mut self, now: Instant) -> PolicySnapshot {
        self.pressure = PressureBand::Critical;
        self.normal_streak = 0;
        self.stable_since = None;
        self.pressure_exited_at = None;
        self.mode = Mode::Pressure;
        self.current_permits = 0;
        self.current_target_bytes = 48 * MIB;
        self.revision = self.revision.saturating_add(1);
        self.snapshot(now)
    }
}

pub struct Governor {
    policy: ArcSwap<PolicySnapshot>,
    state: Mutex<GovernorState>,
    permits: CpuPermitPool,
    starvation_active: AtomicBool,
}

impl Governor {
    pub fn new(available_cores: usize) -> Self {
        let initial = PolicySnapshot::initial(available_cores);
        let permits = CpuPermitPool::new(initial.optional_cpu_permits);
        Self {
            policy: ArcSwap::from_pointee(initial),
            state: Mutex::new(GovernorState::new(available_cores)),
            permits,
            starvation_active: AtomicBool::new(false),
        }
    }

    pub fn global() -> &'static Self {
        static GLOBAL: LazyLock<Governor> =
            LazyLock::new(|| Governor::new(super::available_parallelism()));
        &GLOBAL
    }

    pub fn current(&self) -> Arc<PolicySnapshot> {
        self.policy.load_full()
    }

    pub fn evaluate(&self, sample: GaugeSample, now: Instant) -> Arc<PolicySnapshot> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let snapshot = Arc::new(state.evaluate(sample, now));
        self.permits.set_limit(snapshot.optional_cpu_permits);
        self.policy.store(snapshot.clone());
        snapshot
    }

    pub fn signal_control_input(&self, now: Instant) -> Arc<PolicySnapshot> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let snapshot = Arc::new(state.signal_control_input(now));
        self.permits.set_limit(snapshot.optional_cpu_permits);
        self.policy.store(snapshot.clone());
        snapshot
    }

    pub fn signal_critical_pressure(&self, now: Instant) -> Arc<PolicySnapshot> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let snapshot = Arc::new(state.signal_critical_pressure(now));
        self.permits.set_limit(snapshot.optional_cpu_permits);
        self.policy.store(snapshot.clone());
        snapshot
    }

    pub fn try_acquire_optional_cpu(&self) -> Result<CpuPermit<'_>, PermitError> {
        self.permits.try_acquire()
    }

    pub fn acquire_optional_cpu_or_starved(
        &self,
        waited: Duration,
    ) -> Result<OptionalCpuPermit<'_>, PermitError> {
        match self.permits.try_acquire() {
            Ok(permit) => Ok(OptionalCpuPermit::Pooled(permit)),
            Err(PermitError::ReentryBlocked) => Err(PermitError::ReentryBlocked),
            Err(PermitError::Exhausted) => {
                let floor = if self.current().pressure >= PressureBand::Elevated {
                    STARVATION_FLOOR_PRESSURE
                } else {
                    STARVATION_FLOOR_IDLE
                };
                if waited < floor {
                    return Err(PermitError::Exhausted);
                }
                self.starvation_active
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .map_err(|_| PermitError::Exhausted)?;
                HELD_OPTIONAL_PERMITS.set(HELD_OPTIONAL_PERMITS.get() + 1);
                Ok(OptionalCpuPermit::StarvationFloor {
                    flag: &self.starvation_active,
                    active: true,
                })
            }
        }
    }

    pub fn acquire_optional_blocking(
        &self,
        poll_interval: Duration,
    ) -> Result<(OptionalCpuPermit<'_>, BatchPolicy), PermitError> {
        let started = Instant::now();
        let pause = poll_interval.min(Duration::from_millis(10));
        loop {
            match self.acquire_optional_cpu_or_starved(started.elapsed()) {
                Ok(permit) => {
                    let base = self.current().batch;
                    let batch = if permit.is_starvation_fallback() {
                        base.starvation_slice()
                    } else {
                        base
                    };
                    return Ok((permit, batch));
                }
                Err(PermitError::ReentryBlocked) => return Err(PermitError::ReentryBlocked),
                Err(PermitError::Exhausted) => {
                    if pause.is_zero() {
                        std::thread::yield_now();
                    } else {
                        std::thread::sleep(pause);
                    }
                }
            }
        }
    }

    pub fn active_optional_cpu_permits(&self) -> usize {
        self.permits.active()
    }
}

pub enum OptionalCpuPermit<'a> {
    Pooled(CpuPermit<'a>),
    StarvationFloor { flag: &'a AtomicBool, active: bool },
}

impl OptionalCpuPermit<'_> {
    pub fn is_starvation_fallback(&self) -> bool {
        matches!(self, Self::StarvationFloor { .. })
    }
}

impl Drop for OptionalCpuPermit<'_> {
    fn drop(&mut self) {
        if let Self::StarvationFloor { flag, active } = self
            && *active
        {
            *active = false;
            HELD_OPTIONAL_PERMITS.set(HELD_OPTIONAL_PERMITS.get().saturating_sub(1));
            flag.store(false, Ordering::Release);
        }
    }
}

thread_local! {
    static HELD_OPTIONAL_PERMITS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermitError {
    Exhausted,
    ReentryBlocked,
}

pub struct CpuPermitPool {
    limit: AtomicUsize,
    active: AtomicUsize,
}

impl CpuPermitPool {
    pub const fn new(limit: usize) -> Self {
        Self {
            limit: AtomicUsize::new(limit),
            active: AtomicUsize::new(0),
        }
    }

    pub fn set_limit(&self, limit: usize) {
        self.limit.store(limit, Ordering::Release);
    }

    pub fn limit(&self) -> usize {
        self.limit.load(Ordering::Acquire)
    }

    pub fn active(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    pub fn try_acquire(&self) -> Result<CpuPermit<'_>, PermitError> {
        if HELD_OPTIONAL_PERMITS.get() > 0 {
            return Err(PermitError::ReentryBlocked);
        }
        let limit = self.limit.load(Ordering::Acquire);
        self.active
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current < limit).then_some(current + 1)
            })
            .map_err(|_| PermitError::Exhausted)?;
        HELD_OPTIONAL_PERMITS.set(HELD_OPTIONAL_PERMITS.get() + 1);
        Ok(CpuPermit {
            pool: self,
            active: true,
        })
    }
}

pub struct CpuPermit<'a> {
    pool: &'a CpuPermitPool,
    active: bool,
}

impl Drop for CpuPermit<'_> {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            HELD_OPTIONAL_PERMITS.set(HELD_OPTIONAL_PERMITS.get().saturating_sub(1));
            let _ = self
                .pool
                .active
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    Some(current.saturating_sub(1))
                });
        }
    }
}

pub struct SliceTracker {
    started: Instant,
    max_items: usize,
    max_bytes: usize,
    max_slice: Duration,
    items: usize,
    bytes: usize,
}

impl SliceTracker {
    pub fn new(max_items: usize, max_bytes: usize, max_slice: Duration, now: Instant) -> Self {
        Self {
            started: now,
            max_items: max_items.max(1),
            max_bytes: max_bytes.max(1),
            max_slice,
            items: 0,
            bytes: 0,
        }
    }

    pub fn can_admit(&self, next_item_bytes: usize, now: Instant) -> bool {
        self.can_hold(next_item_bytes)
            && (self.items == 0 || now.saturating_duration_since(self.started) < self.max_slice)
    }

    pub fn can_hold(&self, next_item_bytes: usize) -> bool {
        self.items == 0
            || (self.items < self.max_items
                && self.bytes.saturating_add(next_item_bytes) <= self.max_bytes)
    }

    pub fn record(&mut self, item_bytes: usize) {
        self.items = self.items.saturating_add(1);
        self.bytes = self.bytes.saturating_add(item_bytes);
    }

    pub fn items(&self) -> usize {
        self.items
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_hysteresis_requires_three_normal_samples_and_delays_permit_and_cache_recovery() {
        let gov = Governor::new(12);
        let t0 = Instant::now();

        let active = gov.evaluate(
            GaugeSample {
                managed_bytes: 40 * MIB,
                active_sessions: 2,
                ..GaugeSample::default()
            },
            t0,
        );
        assert_eq!(active.mode, Mode::Active);
        assert_eq!(active.optional_cpu_permits, 2);
        assert_eq!(active.managed_memory_target_bytes, 96 * MIB);

        let burst = gov.evaluate(
            GaugeSample {
                managed_bytes: 50 * MIB,
                active_sessions: 2,
                burst_demand: true,
                cpu_headroom_pct: 60,
                ..GaugeSample::default()
            },
            t0 + Duration::from_secs(1),
        );
        assert_eq!(burst.mode, Mode::Burst);
        assert_eq!(burst.optional_cpu_permits, 3);
        assert_eq!(burst.managed_memory_target_bytes, 152 * MIB);

        let critical = gov.evaluate(
            GaugeSample {
                managed_bytes: 146 * MIB,
                active_sessions: 2,
                ..GaugeSample::default()
            },
            t0 + Duration::from_secs(2),
        );
        assert_eq!(critical.mode, Mode::Pressure);
        assert_eq!(critical.pressure, PressureBand::Critical);
        assert_eq!(critical.optional_cpu_permits, 0);
        assert_eq!(critical.managed_memory_target_bytes, 48 * MIB);

        let normal = GaugeSample {
            managed_bytes: 30 * MIB,
            active_sessions: 2,
            burst_demand: true,
            cpu_headroom_pct: 70,
            ..GaugeSample::default()
        };
        let n1 = gov.evaluate(normal, t0 + Duration::from_secs(3));
        assert_eq!(n1.pressure, PressureBand::Critical);
        assert_eq!(n1.optional_cpu_permits, 0);
        let n2 = gov.evaluate(normal, t0 + Duration::from_secs(4));
        assert_eq!(n2.pressure, PressureBand::Critical);
        assert_eq!(n2.optional_cpu_permits, 0);

        let exit_at = t0 + Duration::from_secs(5);
        let n3 = gov.evaluate(normal, exit_at);
        assert_eq!(n3.pressure, PressureBand::Normal);
        assert_eq!(n3.mode, Mode::Recovery);
        assert_eq!(n3.optional_cpu_permits, 0);
        assert!(!n3.cache_regrowth_allowed);
        assert_eq!(n3.managed_memory_target_bytes, 48 * MIB);

        let before_stable = gov.evaluate(normal, exit_at + Duration::from_secs(14));
        assert_eq!(before_stable.optional_cpu_permits, 0);

        let first_restore = gov.evaluate(normal, exit_at + Duration::from_secs(15));
        assert_eq!(first_restore.optional_cpu_permits, 1);
        assert!(!first_restore.cache_regrowth_allowed);

        let too_soon = gov.evaluate(normal, exit_at + Duration::from_secs(18));
        assert_eq!(too_soon.optional_cpu_permits, 1);

        let second_restore = gov.evaluate(normal, exit_at + Duration::from_secs(20));
        assert_eq!(second_restore.optional_cpu_permits, 2);

        let third_restore = gov.evaluate(normal, exit_at + Duration::from_secs(25));
        assert_eq!(third_restore.optional_cpu_permits, 3);
        assert!(!third_restore.cache_regrowth_allowed);
        assert_eq!(third_restore.managed_memory_target_bytes, 48 * MIB);

        let cache_regrown = gov.evaluate(normal, exit_at + Duration::from_secs(30));
        assert!(cache_regrown.cache_regrowth_allowed);
        assert_eq!(cache_regrown.mode, Mode::Burst);
        assert_eq!(cache_regrown.managed_memory_target_bytes, 152 * MIB);
    }

    #[test]
    fn cpu_permit_pool_prevents_nested_reentry_and_slice_tracker_never_strands_large_item() {
        let gov = Governor::new(12);
        let t0 = Instant::now();
        gov.evaluate(
            GaugeSample {
                managed_bytes: 10 * MIB,
                active_sessions: 1,
                ..GaugeSample::default()
            },
            t0,
        );
        let first = gov.try_acquire_optional_cpu().unwrap();
        assert_eq!(gov.active_optional_cpu_permits(), 1);
        assert_eq!(
            gov.try_acquire_optional_cpu().err(),
            Some(PermitError::ReentryBlocked)
        );
        drop(first);
        assert_eq!(gov.active_optional_cpu_permits(), 0);

        let mut slice = SliceTracker::new(
            BatchPolicy::PILOT.projection_records,
            BatchPolicy::PILOT.max_bytes,
            BatchPolicy::PILOT.max_slice,
            t0,
        );
        assert!(slice.can_admit(2 * MIB as usize, t0));
        slice.record(2 * MIB as usize);
        assert!(!slice.can_admit(64, t0));
        assert_eq!(slice.items(), 1);

        let mut scanned = SliceTracker::new(3, 1_000, BatchPolicy::PILOT.max_slice, t0);
        scanned.record(100);
        let late = t0 + Duration::from_secs(1);
        assert!(!scanned.can_admit(100, late));
        assert!(scanned.can_hold(100));
        scanned.record(100);
        scanned.record(100);
        assert!(!scanned.can_hold(100));
        let mut bytes = SliceTracker::new(8, 150, BatchPolicy::PILOT.max_slice, t0);
        bytes.record(100);
        assert!(!bytes.can_hold(100));
    }

    #[test]
    fn signal_control_input_preserves_recovery_before_stable_period() {
        let gov = Governor::new(12);
        let t0 = Instant::now();
        gov.evaluate(
            GaugeSample {
                managed_bytes: 146 * MIB,
                active_sessions: 2,
                ..GaugeSample::default()
            },
            t0,
        );
        let normal = GaugeSample {
            managed_bytes: 30 * MIB,
            active_sessions: 2,
            burst_demand: true,
            cpu_headroom_pct: 70,
            ..GaugeSample::default()
        };
        gov.evaluate(normal, t0 + Duration::from_secs(1));
        gov.evaluate(normal, t0 + Duration::from_secs(2));
        let exit_at = t0 + Duration::from_secs(3);
        let entered = gov.evaluate(normal, exit_at);
        assert_eq!(entered.mode, Mode::Recovery);
        assert_eq!(entered.optional_cpu_permits, 0);

        let after_control = gov.signal_control_input(exit_at + Duration::from_secs(5));
        assert_eq!(after_control.mode, Mode::Recovery);
        assert_eq!(after_control.optional_cpu_permits, 0);
        assert!(!after_control.cache_regrowth_allowed);
        assert_eq!(after_control.managed_memory_target_bytes, 48 * MIB);

        let before_stable = gov.evaluate(normal, exit_at + Duration::from_secs(10));
        assert_eq!(before_stable.mode, Mode::Recovery);
        assert_eq!(before_stable.optional_cpu_permits, 0);
        assert!(!before_stable.cache_regrowth_allowed);

        let first_restore = gov.evaluate(normal, exit_at + Duration::from_secs(15));
        assert_eq!(first_restore.mode, Mode::Recovery);
        assert_eq!(first_restore.optional_cpu_permits, 1);

        let regrown = gov.evaluate(normal, exit_at + Duration::from_secs(30));
        assert!(regrown.cache_regrowth_allowed);
    }

    #[test]
    fn optional_cpu_starvation_floor_guarantees_single_fallback_progress_without_reentry() {
        let gov = Arc::new(Governor::new(12));
        let t0 = Instant::now();
        gov.evaluate(
            GaugeSample {
                managed_bytes: 146 * MIB,
                active_sessions: 2,
                ..GaugeSample::default()
            },
            t0,
        );
        assert_eq!(
            gov.try_acquire_optional_cpu().err(),
            Some(PermitError::Exhausted)
        );
        assert_eq!(
            gov.acquire_optional_cpu_or_starved(Duration::from_millis(10))
                .err(),
            Some(PermitError::Exhausted)
        );
        let guard = gov
            .acquire_optional_cpu_or_starved(STARVATION_FLOOR_PRESSURE)
            .expect("aged optional work must get one starvation-free fallback slice");
        assert!(guard.is_starvation_fallback());
        assert_eq!(
            gov.acquire_optional_cpu_or_starved(STARVATION_FLOOR_PRESSURE)
                .err(),
            Some(PermitError::ReentryBlocked)
        );
        let peer = Arc::clone(&gov);
        let concurrent = std::thread::spawn(move || {
            peer.acquire_optional_cpu_or_starved(STARVATION_FLOOR_PRESSURE)
                .err()
        })
        .join()
        .unwrap();
        assert_eq!(concurrent, Some(PermitError::Exhausted));
        drop(guard);
        let next = gov
            .acquire_optional_cpu_or_starved(STARVATION_FLOOR_PRESSURE)
            .expect("next aged optional slice must proceed after release");
        assert!(next.is_starvation_fallback());
    }
}
