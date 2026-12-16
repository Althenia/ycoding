use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum ResourceClass {
    Task = 0,
    BlockingJob = 1,
    CancellationScope = 2,
    ChannelSender = 3,
    Snapshot = 4,
    Timer = 5,
    Socket = 6,
    NativeCallback = 7,
    ProviderClient = 8,
    BrowserOwner = 9,
    McpOwner = 10,
    ChildProcess = 11,
    Watcher = 12,
    LocationActor = 13,
    LocationService = 14,
    DetachedJob = 15,
}

impl ResourceClass {
    pub const COUNT: usize = 16;

    pub const ALL: [Self; Self::COUNT] = [
        Self::Task,
        Self::BlockingJob,
        Self::CancellationScope,
        Self::ChannelSender,
        Self::Snapshot,
        Self::Timer,
        Self::Socket,
        Self::NativeCallback,
        Self::ProviderClient,
        Self::BrowserOwner,
        Self::McpOwner,
        Self::ChildProcess,
        Self::Watcher,
        Self::LocationActor,
        Self::LocationService,
        Self::DetachedJob,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::BlockingJob => "blocking_job",
            Self::CancellationScope => "cancellation_scope",
            Self::ChannelSender => "channel_sender",
            Self::Snapshot => "snapshot",
            Self::Timer => "timer",
            Self::Socket => "socket",
            Self::NativeCallback => "native_callback",
            Self::ProviderClient => "provider_client",
            Self::BrowserOwner => "browser_owner",
            Self::McpOwner => "mcp_owner",
            Self::ChildProcess => "child_process",
            Self::Watcher => "watcher",
            Self::LocationActor => "location_actor",
            Self::LocationService => "location_service",
            Self::DetachedJob => "detached_job",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClassMetrics {
    pub created: u64,
    pub released: u64,
    pub active: usize,
    pub peak: usize,
    pub retained_bytes: u64,
    pub cleanup_failures: u64,
    pub cancellation_requested: u64,
    pub cancellation_completed: u64,
}

struct AtomicClassCounters {
    created: AtomicU64,
    released: AtomicU64,
    active: AtomicUsize,
    peak: AtomicUsize,
    retained_bytes: AtomicU64,
    cleanup_failures: AtomicU64,
    cancellation_requested: AtomicU64,
    cancellation_completed: AtomicU64,
}

impl AtomicClassCounters {
    const fn new() -> Self {
        Self {
            created: AtomicU64::new(0),
            released: AtomicU64::new(0),
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            retained_bytes: AtomicU64::new(0),
            cleanup_failures: AtomicU64::new(0),
            cancellation_requested: AtomicU64::new(0),
            cancellation_completed: AtomicU64::new(0),
        }
    }

    fn record_created(&self, bytes: u64) {
        self.created.fetch_add(1, Ordering::Relaxed);
        let active = self.active.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.peak.fetch_max(active, Ordering::AcqRel);
        if bytes > 0 {
            self.retained_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    fn record_released(&self, bytes: u64) {
        self.released.fetch_add(1, Ordering::Relaxed);
        let _ = self
            .active
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_sub(1))
            });
        if bytes > 0 {
            let _ =
                self.retained_bytes
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                        Some(current.saturating_sub(bytes))
                    });
        }
    }

    fn record_cleanup_failure(&self) {
        self.cleanup_failures.fetch_add(1, Ordering::Relaxed);
    }

    fn record_cancel_requested(&self) {
        self.cancellation_requested.fetch_add(1, Ordering::Relaxed);
    }

    fn record_cancel_completed(&self) {
        self.cancellation_completed.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self) -> ClassMetrics {
        ClassMetrics {
            created: self.created.load(Ordering::Acquire),
            released: self.released.load(Ordering::Acquire),
            active: self.active.load(Ordering::Acquire),
            peak: self.peak.load(Ordering::Acquire),
            retained_bytes: self.retained_bytes.load(Ordering::Acquire),
            cleanup_failures: self.cleanup_failures.load(Ordering::Acquire),
            cancellation_requested: self.cancellation_requested.load(Ordering::Acquire),
            cancellation_completed: self.cancellation_completed.load(Ordering::Acquire),
        }
    }
}

pub struct Registry {
    classes: [AtomicClassCounters; ResourceClass::COUNT],
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry").finish_non_exhaustive()
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    pub const fn new() -> Self {
        Self {
            classes: [const { AtomicClassCounters::new() }; ResourceClass::COUNT],
        }
    }

    pub fn global() -> &'static Self {
        static GLOBAL: Registry = Registry::new();
        &GLOBAL
    }

    pub fn record_created(&self, class: ResourceClass, bytes: u64) {
        self.classes[class as usize].record_created(bytes);
    }

    pub fn record_released(&self, class: ResourceClass, bytes: u64) {
        self.classes[class as usize].record_released(bytes);
    }

    pub fn record_cleanup_failure(&self, class: ResourceClass) {
        self.classes[class as usize].record_cleanup_failure();
    }

    pub fn record_cancel_requested(&self, class: ResourceClass) {
        self.classes[class as usize].record_cancel_requested();
    }

    pub fn record_cancel_completed(&self, class: ResourceClass) {
        self.classes[class as usize].record_cancel_completed();
    }

    pub fn metrics(&self, class: ResourceClass) -> ClassMetrics {
        self.classes[class as usize].snapshot()
    }

    pub fn snapshot_all(&self) -> [(ResourceClass, ClassMetrics); ResourceClass::COUNT] {
        ResourceClass::ALL.map(|class| (class, self.metrics(class)))
    }

    pub fn guard(&'static self, class: ResourceClass, bytes: u64) -> ResourceGuard {
        self.record_created(class, bytes);
        ResourceGuard {
            registry: self,
            class,
            bytes,
            active: true,
        }
    }
}

#[derive(Debug)]
pub struct ResourceGuard {
    registry: &'static Registry,
    class: ResourceClass,
    bytes: u64,
    active: bool,
}

impl ResourceGuard {
    pub fn new(class: ResourceClass, bytes: u64) -> Self {
        Registry::global().guard(class, bytes)
    }

    pub fn set_retained_bytes(&mut self, next_bytes: u64) {
        if !self.active || next_bytes == self.bytes {
            return;
        }
        let counters = &self.registry.classes[self.class as usize];
        if next_bytes > self.bytes {
            counters
                .retained_bytes
                .fetch_add(next_bytes - self.bytes, Ordering::Relaxed);
        } else {
            let delta = self.bytes - next_bytes;
            let _ = counters.retained_bytes.try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |current| Some(current.saturating_sub(delta)),
            );
        }
        self.bytes = next_bytes;
    }

    pub fn mark_cleanup_failed(&self) {
        self.registry.record_cleanup_failure(self.class);
    }

    pub fn release(mut self) {
        if self.active {
            self.active = false;
            self.registry.record_released(self.class, self.bytes);
        }
    }
}

impl Drop for ResourceGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.registry.record_released(self.class, self.bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_tracks_lifecycle_and_cancellation_separately_without_per_id_growth() {
        let registry = Registry::new();
        for _ in 0..256 {
            registry.record_created(ResourceClass::Task, 128);
            registry.record_cancel_requested(ResourceClass::Task);
        }
        let mid = registry.metrics(ResourceClass::Task);
        assert_eq!(mid.created, 256);
        assert_eq!(mid.active, 256);
        assert_eq!(mid.peak, 256);
        assert_eq!(mid.retained_bytes, 256 * 128);
        assert_eq!(mid.cancellation_requested, 256);
        assert_eq!(mid.cancellation_completed, 0);

        for _ in 0..256 {
            registry.record_cancel_completed(ResourceClass::Task);
            registry.record_released(ResourceClass::Task, 128);
        }
        registry.record_cleanup_failure(ResourceClass::Task);
        let end = registry.metrics(ResourceClass::Task);
        assert_eq!(end.created, 256);
        assert_eq!(end.released, 256);
        assert_eq!(end.active, 0);
        assert_eq!(end.peak, 256);
        assert_eq!(end.retained_bytes, 0);
        assert_eq!(end.cancellation_requested, 256);
        assert_eq!(end.cancellation_completed, 256);
        assert_eq!(end.cleanup_failures, 1);
        assert_eq!(registry.snapshot_all().len(), ResourceClass::COUNT);
    }
}
