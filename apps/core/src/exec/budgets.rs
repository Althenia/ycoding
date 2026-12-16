use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

pub const MIB: u64 = 1024 * 1024;
pub const KIB: u64 = 1024;

pub const CORE_PAGE_CACHE_BYTES: u64 = 32 * MIB;
pub const READ_STORE_PAGE_CACHE_BYTES: u64 = 16 * MIB;
pub const DUCKDB_ANALYTICAL_BYTES: u64 = 128 * MIB;
pub const DUCKDB_OPERATIONAL_BYTES: u64 = 32 * MIB;
pub const NOMINAL_ENGINE_BUDGET_BYTES: u64 = 360 * MIB;

pub const TOTAL_MANAGED_IDLE_BYTES: u64 = 28 * MIB;
pub const TOTAL_MANAGED_ACTIVE_BYTES: u64 = 96 * MIB;
pub const TOTAL_MANAGED_HARD_BYTES: u64 = 152 * MIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum CacheOwner {
    HistoricalTranscriptWindows = 0,
    LiveTranscriptState = 1,
    SessionMetadata = 2,
    PreparedQueries = 3,
    EventAndQueueBuffers = 4,
    UsageAndReports = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerBudget {
    pub idle_bytes: u64,
    pub active_bytes: u64,
    pub hard_bytes: u64,
}

impl CacheOwner {
    pub const COUNT: usize = 6;

    pub const ALL: [Self; Self::COUNT] = [
        Self::HistoricalTranscriptWindows,
        Self::LiveTranscriptState,
        Self::SessionMetadata,
        Self::PreparedQueries,
        Self::EventAndQueueBuffers,
        Self::UsageAndReports,
    ];

    pub const fn budget(self) -> OwnerBudget {
        match self {
            Self::HistoricalTranscriptWindows => OwnerBudget {
                idle_bytes: 8 * MIB,
                active_bytes: 20 * MIB,
                hard_bytes: 32 * MIB,
            },
            Self::LiveTranscriptState => OwnerBudget {
                idle_bytes: 0,
                active_bytes: 20 * MIB,
                hard_bytes: 32 * MIB,
            },
            Self::SessionMetadata => OwnerBudget {
                idle_bytes: 8 * MIB,
                active_bytes: 12 * MIB,
                hard_bytes: 16 * MIB,
            },
            Self::PreparedQueries => OwnerBudget {
                idle_bytes: 4 * MIB,
                active_bytes: 12 * MIB,
                hard_bytes: 24 * MIB,
            },
            Self::EventAndQueueBuffers => OwnerBudget {
                idle_bytes: 4 * MIB,
                active_bytes: 20 * MIB,
                hard_bytes: 32 * MIB,
            },
            Self::UsageAndReports => OwnerBudget {
                idle_bytes: 4 * MIB,
                active_bytes: 12 * MIB,
                hard_bytes: 16 * MIB,
            },
        }
    }

    pub const fn one_shot_bypass_bytes(self) -> u64 {
        self.budget().hard_bytes / 4
    }

    pub const fn should_bypass_cache(self, entry_bytes: u64) -> bool {
        entry_bytes > self.one_shot_bypass_bytes()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum EventLane {
    Controls = 0,
    PromptAndWriteIntents = 1,
    ProjectionHints = 2,
    AnalyticsHints = 3,
    Maintenance = 4,
    ReliableDelivery = 5,
    LiveDeltas = 6,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventLaneBudget {
    pub max_items: Option<usize>,
    pub max_bytes: u64,
    pub replaceable: bool,
    pub protected_command: bool,
}

impl EventLane {
    pub const COUNT: usize = 7;

    pub const ALL: [Self; Self::COUNT] = [
        Self::Controls,
        Self::PromptAndWriteIntents,
        Self::ProjectionHints,
        Self::AnalyticsHints,
        Self::Maintenance,
        Self::ReliableDelivery,
        Self::LiveDeltas,
    ];

    pub const fn budget(self) -> EventLaneBudget {
        match self {
            Self::Controls => EventLaneBudget {
                max_items: Some(128),
                max_bytes: MIB,
                replaceable: false,
                protected_command: true,
            },
            Self::PromptAndWriteIntents => EventLaneBudget {
                max_items: Some(256),
                max_bytes: 3 * MIB,
                replaceable: false,
                protected_command: true,
            },
            Self::ProjectionHints => EventLaneBudget {
                max_items: Some(512),
                max_bytes: 2 * MIB,
                replaceable: true,
                protected_command: false,
            },
            Self::AnalyticsHints => EventLaneBudget {
                max_items: Some(64),
                max_bytes: MIB,
                replaceable: true,
                protected_command: false,
            },
            Self::Maintenance => EventLaneBudget {
                max_items: Some(32),
                max_bytes: MIB,
                replaceable: true,
                protected_command: false,
            },
            Self::ReliableDelivery => EventLaneBudget {
                max_items: None,
                max_bytes: 16 * MIB,
                replaceable: false,
                protected_command: false,
            },
            Self::LiveDeltas => EventLaneBudget {
                max_items: None,
                max_bytes: 8 * MIB,
                replaceable: true,
                protected_command: false,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TrimStage {
    StopSpeculation,
    ColdReportsAndHistory,
    UnusedSegments,
    InactiveMetadata,
    UnleasedServices,
}

impl TrimStage {
    pub const ORDER: [Self; 5] = [
        Self::StopSpeculation,
        Self::ColdReportsAndHistory,
        Self::UnusedSegments,
        Self::InactiveMetadata,
        Self::UnleasedServices,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetError {
    OwnerHardLimit {
        owner: CacheOwner,
        requested: u64,
        limit: u64,
    },
    TotalHardLimit {
        requested: u64,
        limit: u64,
    },
    LaneItemLimit {
        lane: EventLane,
        limit: usize,
    },
    LaneByteLimit {
        lane: EventLane,
        limit: u64,
    },
    BackpressureRequired,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnerUsage {
    pub logical_bytes: u64,
    pub physical_bytes: u64,
    pub protected_dirty_bytes: u64,
    pub evictions: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneUsage {
    pub items: usize,
    pub logical_bytes: u64,
    pub physical_bytes: u64,
    pub coalesced: u64,
    pub rejected: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventDisposition {
    Admitted,
    CoalesceOrResumeDurable,
    Backpressure,
}

struct AtomicOwnerCounters {
    logical_bytes: AtomicU64,
    physical_bytes: AtomicU64,
    protected_dirty_bytes: AtomicU64,
    evictions: AtomicU64,
}

impl AtomicOwnerCounters {
    const fn new() -> Self {
        Self {
            logical_bytes: AtomicU64::new(0),
            physical_bytes: AtomicU64::new(0),
            protected_dirty_bytes: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
        }
    }
}

struct AtomicLaneCounters {
    items: AtomicUsize,
    logical_bytes: AtomicU64,
    physical_bytes: AtomicU64,
    coalesced: AtomicU64,
    rejected: AtomicU64,
}

impl AtomicLaneCounters {
    const fn new() -> Self {
        Self {
            items: AtomicUsize::new(0),
            logical_bytes: AtomicU64::new(0),
            physical_bytes: AtomicU64::new(0),
            coalesced: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
        }
    }
}

pub struct BudgetRegistry {
    owners: [AtomicOwnerCounters; CacheOwner::COUNT],
    lanes: [AtomicLaneCounters; EventLane::COUNT],
    total_physical_bytes: AtomicU64,
    total_hard_bytes: AtomicU64,
}

impl Default for BudgetRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BudgetRegistry {
    pub const fn new() -> Self {
        Self {
            owners: [const { AtomicOwnerCounters::new() }; CacheOwner::COUNT],
            lanes: [const { AtomicLaneCounters::new() }; EventLane::COUNT],
            total_physical_bytes: AtomicU64::new(0),
            total_hard_bytes: AtomicU64::new(TOTAL_MANAGED_HARD_BYTES),
        }
    }

    pub fn global() -> &'static Self {
        static GLOBAL: BudgetRegistry = BudgetRegistry::new();
        &GLOBAL
    }

    pub fn total_physical_bytes(&self) -> u64 {
        self.total_physical_bytes.load(Ordering::Acquire)
    }

    pub fn total_hard_bytes(&self) -> u64 {
        self.total_hard_bytes.load(Ordering::Acquire)
    }

    pub fn owner_usage(&self, owner: CacheOwner) -> OwnerUsage {
        let slot = &self.owners[owner as usize];
        OwnerUsage {
            logical_bytes: slot.logical_bytes.load(Ordering::Acquire),
            physical_bytes: slot.physical_bytes.load(Ordering::Acquire),
            protected_dirty_bytes: slot.protected_dirty_bytes.load(Ordering::Acquire),
            evictions: slot.evictions.load(Ordering::Acquire),
        }
    }

    pub fn lane_usage(&self, lane: EventLane) -> LaneUsage {
        let slot = &self.lanes[lane as usize];
        LaneUsage {
            items: slot.items.load(Ordering::Acquire),
            logical_bytes: slot.logical_bytes.load(Ordering::Acquire),
            physical_bytes: slot.physical_bytes.load(Ordering::Acquire),
            coalesced: slot.coalesced.load(Ordering::Acquire),
            rejected: slot.rejected.load(Ordering::Acquire),
        }
    }

    pub fn try_reserve(
        &self,
        owner: CacheOwner,
        logical_bytes: u64,
        physical_bytes: u64,
        protected_dirty: bool,
    ) -> Result<AllocationLease<'_>, BudgetError> {
        self.reserve_counters(owner, logical_bytes, physical_bytes, protected_dirty)?;
        Ok(AllocationLease {
            registry: self,
            owner,
            logical_bytes,
            physical_bytes,
            protected_dirty,
            active: true,
        })
    }

    fn reserve_counters(
        &self,
        owner: CacheOwner,
        logical_bytes: u64,
        physical_bytes: u64,
        protected_dirty: bool,
    ) -> Result<(), BudgetError> {
        let base_hard = owner.budget().hard_bytes;
        let hard = if owner == CacheOwner::EventAndQueueBuffers && !protected_dirty {
            let controls_used = self.lanes[EventLane::Controls as usize]
                .logical_bytes
                .load(Ordering::Acquire);
            let controls_reserve = EventLane::Controls
                .budget()
                .max_bytes
                .saturating_sub(controls_used);
            base_hard.saturating_sub(controls_reserve)
        } else {
            base_hard
        };
        let slot = &self.owners[owner as usize];
        let total_hard = self.total_hard_bytes.load(Ordering::Acquire);

        if physical_bytes > 0 {
            self.total_physical_bytes
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    let next = current.checked_add(physical_bytes)?;
                    (next <= total_hard).then_some(next)
                })
                .map_err(|_| BudgetError::TotalHardLimit {
                    requested: physical_bytes,
                    limit: total_hard,
                })?;
        }

        let owner_res =
            slot.logical_bytes
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    let next = current.checked_add(logical_bytes)?;
                    (next <= hard).then_some(next)
                });
        if owner_res.is_err() {
            if physical_bytes > 0 {
                let _ = self.total_physical_bytes.try_update(
                    Ordering::AcqRel,
                    Ordering::Acquire,
                    |current| Some(current.saturating_sub(physical_bytes)),
                );
            }
            return Err(BudgetError::OwnerHardLimit {
                owner,
                requested: logical_bytes,
                limit: hard,
            });
        }

        if physical_bytes > 0 {
            slot.physical_bytes
                .fetch_add(physical_bytes, Ordering::AcqRel);
        }
        if protected_dirty && logical_bytes > 0 {
            slot.protected_dirty_bytes
                .fetch_add(logical_bytes, Ordering::AcqRel);
        }

        Ok(())
    }

    fn admit_event_counters(
        &self,
        lane: EventLane,
        items: usize,
        logical_bytes: u64,
        physical_bytes: u64,
    ) -> Result<(), (EventDisposition, BudgetError)> {
        let spec = lane.budget();
        let slot = &self.lanes[lane as usize];

        if let Some(max_items) = spec.max_items {
            let ok = slot
                .items
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    let next = current.checked_add(items)?;
                    (next <= max_items).then_some(next)
                })
                .is_ok();
            if !ok {
                if spec.replaceable {
                    slot.coalesced.fetch_add(1, Ordering::Relaxed);
                    return Err((
                        EventDisposition::CoalesceOrResumeDurable,
                        BudgetError::LaneItemLimit {
                            lane,
                            limit: max_items,
                        },
                    ));
                }
                slot.rejected.fetch_add(1, Ordering::Relaxed);
                return Err((
                    EventDisposition::Backpressure,
                    BudgetError::LaneItemLimit {
                        lane,
                        limit: max_items,
                    },
                ));
            }
        } else {
            slot.items.fetch_add(items, Ordering::AcqRel);
        }

        let bytes_ok = slot
            .logical_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                let next = current.checked_add(logical_bytes)?;
                (next <= spec.max_bytes).then_some(next)
            })
            .is_ok();
        if !bytes_ok {
            let _ = slot
                .items
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    Some(current.saturating_sub(items))
                });
            if spec.replaceable {
                slot.coalesced.fetch_add(1, Ordering::Relaxed);
                return Err((
                    EventDisposition::CoalesceOrResumeDurable,
                    BudgetError::LaneByteLimit {
                        lane,
                        limit: spec.max_bytes,
                    },
                ));
            }
            slot.rejected.fetch_add(1, Ordering::Relaxed);
            return Err((
                EventDisposition::Backpressure,
                BudgetError::LaneByteLimit {
                    lane,
                    limit: spec.max_bytes,
                },
            ));
        }

        if let Err(error) = self.reserve_counters(
            CacheOwner::EventAndQueueBuffers,
            logical_bytes,
            physical_bytes,
            spec.protected_command,
        ) {
            let _ = slot
                .items
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    Some(current.saturating_sub(items))
                });
            let _ = slot
                .logical_bytes
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    Some(current.saturating_sub(logical_bytes))
                });
            if spec.replaceable {
                slot.coalesced.fetch_add(1, Ordering::Relaxed);
                return Err((EventDisposition::CoalesceOrResumeDurable, error));
            }
            slot.rejected.fetch_add(1, Ordering::Relaxed);
            return Err((EventDisposition::Backpressure, error));
        }

        if physical_bytes > 0 {
            slot.physical_bytes
                .fetch_add(physical_bytes, Ordering::AcqRel);
        }
        Ok(())
    }

    fn release_event_counters(
        &self,
        lane: EventLane,
        items: usize,
        logical_bytes: u64,
        physical_bytes: u64,
    ) {
        let slot = &self.lanes[lane as usize];
        let _ = slot
            .items
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_sub(items))
            });
        let _ = slot
            .logical_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_sub(logical_bytes))
            });
        if physical_bytes > 0 {
            let _ =
                slot.physical_bytes
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                        Some(current.saturating_sub(physical_bytes))
                    });
        }
        self.release_allocation(
            CacheOwner::EventAndQueueBuffers,
            logical_bytes,
            physical_bytes,
            lane.budget().protected_command,
        );
    }

    pub fn admit_event(
        &self,
        lane: EventLane,
        items: usize,
        logical_bytes: u64,
        physical_bytes: u64,
    ) -> Result<EventLease<'_>, (EventDisposition, BudgetError)> {
        self.admit_event_counters(lane, items, logical_bytes, physical_bytes)?;
        Ok(EventLease {
            registry: self,
            lane,
            items,
            logical_bytes,
            physical_bytes,
            active: true,
        })
    }

    pub fn record_eviction(&self, owner: CacheOwner, count: u64) {
        self.owners[owner as usize]
            .evictions
            .fetch_add(count, Ordering::Relaxed);
    }

    pub fn trimmable_bytes(&self, owner: CacheOwner) -> u64 {
        let usage = self.owner_usage(owner);
        usage
            .logical_bytes
            .saturating_sub(usage.protected_dirty_bytes)
    }

    pub fn trim_plan(&self, target_total_bytes: u64) -> Vec<(TrimStage, u64)> {
        let current = self.total_physical_bytes();
        let mut excess = current.saturating_sub(target_total_bytes);
        if excess == 0 {
            return Vec::new();
        }
        let mut plan = Vec::with_capacity(TrimStage::ORDER.len());
        for stage in TrimStage::ORDER {
            if excess == 0 {
                break;
            }
            let available = match stage {
                TrimStage::StopSpeculation => self.trimmable_bytes(CacheOwner::PreparedQueries),
                TrimStage::ColdReportsAndHistory => {
                    self.trimmable_bytes(CacheOwner::UsageAndReports)
                        + self.trimmable_bytes(CacheOwner::HistoricalTranscriptWindows)
                }
                TrimStage::UnusedSegments => self.trimmable_bytes(CacheOwner::LiveTranscriptState),
                TrimStage::InactiveMetadata => self.trimmable_bytes(CacheOwner::SessionMetadata),
                TrimStage::UnleasedServices => excess,
            };
            let reclaim = available.min(excess);
            plan.push((stage, reclaim));
            excess = excess.saturating_sub(reclaim);
        }
        plan
    }

    fn release_allocation(
        &self,
        owner: CacheOwner,
        logical_bytes: u64,
        physical_bytes: u64,
        protected_dirty: bool,
    ) {
        let slot = &self.owners[owner as usize];
        let _ = slot
            .logical_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_sub(logical_bytes))
            });
        if physical_bytes > 0 {
            let _ =
                slot.physical_bytes
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                        Some(current.saturating_sub(physical_bytes))
                    });
            let _ = self.total_physical_bytes.try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |current| Some(current.saturating_sub(physical_bytes)),
            );
        }
        if protected_dirty && logical_bytes > 0 {
            let _ = slot.protected_dirty_bytes.try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |current| Some(current.saturating_sub(logical_bytes)),
            );
        }
    }
}

pub struct AllocationLease<'a> {
    registry: &'a BudgetRegistry,
    owner: CacheOwner,
    logical_bytes: u64,
    physical_bytes: u64,
    protected_dirty: bool,
    active: bool,
}

impl<'a> AllocationLease<'a> {
    pub fn owner(&self) -> CacheOwner {
        self.owner
    }

    pub fn transfer_owner(&mut self, next_owner: CacheOwner) -> Result<(), BudgetError> {
        if !self.active || self.owner == next_owner {
            return Ok(());
        }
        let next_hard = next_owner.budget().hard_bytes;
        let next_slot = &self.registry.owners[next_owner as usize];
        next_slot
            .logical_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                let next = current.checked_add(self.logical_bytes)?;
                (next <= next_hard).then_some(next)
            })
            .map_err(|_| BudgetError::OwnerHardLimit {
                owner: next_owner,
                requested: self.logical_bytes,
                limit: next_hard,
            })?;
        let old_slot = &self.registry.owners[self.owner as usize];
        let _ = old_slot
            .logical_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                Some(current.saturating_sub(self.logical_bytes))
            });
        if self.physical_bytes > 0 {
            let _ = old_slot.physical_bytes.try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |current| Some(current.saturating_sub(self.physical_bytes)),
            );
            next_slot
                .physical_bytes
                .fetch_add(self.physical_bytes, Ordering::AcqRel);
        }
        if self.protected_dirty && self.logical_bytes > 0 {
            let _ = old_slot.protected_dirty_bytes.try_update(
                Ordering::AcqRel,
                Ordering::Acquire,
                |current| Some(current.saturating_sub(self.logical_bytes)),
            );
            next_slot
                .protected_dirty_bytes
                .fetch_add(self.logical_bytes, Ordering::AcqRel);
        }
        self.owner = next_owner;
        Ok(())
    }
}

impl Drop for AllocationLease<'_> {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.registry.release_allocation(
                self.owner,
                self.logical_bytes,
                self.physical_bytes,
                self.protected_dirty,
            );
        }
    }
}

pub struct EventLease<'a> {
    registry: &'a BudgetRegistry,
    lane: EventLane,
    items: usize,
    logical_bytes: u64,
    physical_bytes: u64,
    active: bool,
}

impl Drop for EventLease<'_> {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.registry.release_event_counters(
                self.lane,
                self.items,
                self.logical_bytes,
                self.physical_bytes,
            );
        }
    }
}

#[derive(Clone)]
pub enum BudgetHandle {
    Global,
    Shared(Arc<BudgetRegistry>),
}

impl BudgetHandle {
    pub fn registry(&self) -> &BudgetRegistry {
        match self {
            Self::Global => BudgetRegistry::global(),
            Self::Shared(registry) => registry,
        }
    }

    pub fn admit_event(
        &self,
        lane: EventLane,
        items: usize,
        logical_bytes: u64,
        physical_bytes: u64,
    ) -> Result<OwnedEventLease, (EventDisposition, BudgetError)> {
        self.registry()
            .admit_event_counters(lane, items, logical_bytes, physical_bytes)?;
        Ok(OwnedEventLease {
            handle: self.clone(),
            lane,
            items,
            logical_bytes,
            physical_bytes,
            active: true,
        })
    }
}

pub struct OwnedEventLease {
    handle: BudgetHandle,
    lane: EventLane,
    items: usize,
    logical_bytes: u64,
    physical_bytes: u64,
    active: bool,
}

impl Drop for OwnedEventLease {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.handle.registry().release_event_counters(
                self.lane,
                self.items,
                self.logical_bytes,
                self.physical_bytes,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_managed_budget_totals_and_event_envelope_match_spec() {
        let idle_sum: u64 = CacheOwner::ALL.iter().map(|o| o.budget().idle_bytes).sum();
        let active_sum: u64 = CacheOwner::ALL
            .iter()
            .map(|o| o.budget().active_bytes)
            .sum();
        let hard_sum: u64 = CacheOwner::ALL.iter().map(|o| o.budget().hard_bytes).sum();
        assert_eq!(idle_sum, TOTAL_MANAGED_IDLE_BYTES);
        assert_eq!(active_sum, TOTAL_MANAGED_ACTIVE_BYTES);
        assert_eq!(hard_sum, TOTAL_MANAGED_HARD_BYTES);

        let lane_sum: u64 = EventLane::ALL.iter().map(|l| l.budget().max_bytes).sum();
        assert_eq!(
            lane_sum,
            CacheOwner::EventAndQueueBuffers.budget().hard_bytes
        );
        assert_eq!(
            TOTAL_MANAGED_HARD_BYTES
                + CORE_PAGE_CACHE_BYTES
                + READ_STORE_PAGE_CACHE_BYTES
                + DUCKDB_ANALYTICAL_BYTES
                + DUCKDB_OPERATIONAL_BYTES,
            NOMINAL_ENGINE_BUDGET_BYTES
        );
    }

    #[test]
    fn physical_allocation_counted_once_across_owner_transfer_and_protected_dirty_never_trimmed() {
        let registry = BudgetRegistry::new();
        let mut lease = registry
            .try_reserve(CacheOwner::LiveTranscriptState, 4 * MIB, 4 * MIB, true)
            .unwrap();
        assert_eq!(registry.total_physical_bytes(), 4 * MIB);
        assert_eq!(registry.trimmable_bytes(CacheOwner::LiveTranscriptState), 0);

        let cold = registry
            .try_reserve(CacheOwner::UsageAndReports, 6 * MIB, 6 * MIB, false)
            .unwrap();
        assert_eq!(registry.total_physical_bytes(), 10 * MIB);

        lease
            .transfer_owner(CacheOwner::HistoricalTranscriptWindows)
            .unwrap();
        assert_eq!(registry.total_physical_bytes(), 10 * MIB);
        assert_eq!(
            registry
                .owner_usage(CacheOwner::LiveTranscriptState)
                .physical_bytes,
            0
        );
        assert_eq!(
            registry
                .owner_usage(CacheOwner::HistoricalTranscriptWindows)
                .protected_dirty_bytes,
            4 * MIB
        );

        let plan = registry.trim_plan(4 * MIB);
        assert_eq!(plan[0].0, TrimStage::StopSpeculation);
        assert_eq!(plan[1], (TrimStage::ColdReportsAndHistory, 6 * MIB));
        assert!(
            registry.trimmable_bytes(CacheOwner::HistoricalTranscriptWindows) == 0,
            "protected dirty buffer must never be scheduled for trim"
        );

        drop(cold);
        drop(lease);
        assert_eq!(registry.total_physical_bytes(), 0);
    }

    #[test]
    fn event_envelope_enforces_backpressure_on_controls_and_coalesce_on_replaceable_lanes() {
        let registry = BudgetRegistry::new();
        let control = registry
            .admit_event(EventLane::Controls, 128, MIB, MIB)
            .unwrap();
        let err = registry
            .admit_event(EventLane::Controls, 1, 64, 64)
            .err()
            .unwrap();
        assert_eq!(err.0, EventDisposition::Backpressure);

        let hint = registry
            .admit_event(EventLane::ProjectionHints, 512, 2 * MIB, 2 * MIB)
            .unwrap();
        let hint_err = registry
            .admit_event(EventLane::ProjectionHints, 1, 64, 64)
            .err()
            .unwrap();
        assert_eq!(hint_err.0, EventDisposition::CoalesceOrResumeDurable);

        assert!(CacheOwner::HistoricalTranscriptWindows.should_bypass_cache(9 * MIB));
        assert!(!CacheOwner::HistoricalTranscriptWindows.should_bypass_cache(4 * MIB));

        drop(hint);
        drop(control);
        assert_eq!(registry.total_physical_bytes(), 0);
        assert_eq!(registry.lane_usage(EventLane::Controls).items, 0);
    }

    #[test]
    fn unprotected_event_buffers_cannot_starve_protected_controls_headroom() {
        let registry = BudgetRegistry::new();
        let bulk = registry
            .try_reserve(CacheOwner::EventAndQueueBuffers, 31 * MIB, 31 * MIB, false)
            .unwrap();
        assert!(
            registry
                .try_reserve(CacheOwner::EventAndQueueBuffers, 1, 1, false)
                .is_err(),
            "unprotected event buffer callers must leave 1 MiB headroom for Controls"
        );
        let control = registry
            .admit_event(EventLane::Controls, 128, MIB, MIB)
            .expect("Controls must still admit inside reserved 1 MiB headroom");
        assert_eq!(registry.total_physical_bytes(), 32 * MIB);
        drop(control);
        drop(bulk);
        assert_eq!(registry.total_physical_bytes(), 0);
    }
}
