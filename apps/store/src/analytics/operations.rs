use super::{Cancellation, Error, Phase, worker::Watchdog};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod history;
pub mod ranking;
pub mod recall;
#[cfg(test)]
mod tests;

pub(super) const FILENAME: &str = "operations.duckdb";
pub(super) const SPILL_DIRECTORY: &str = "operations";
const QUEUE_LIMIT: usize = 2048;
const BATCH_LIMIT: usize = 512;
const INCIDENT_LIMIT: usize = 64;
const EVIDENCE_LIMIT: usize = 2048;
const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const DAY_MS: u64 = 24 * HOUR_MS;
const PERIOD: Duration = Duration::from_secs(1);
const JOIN_POLL: Duration = Duration::from_millis(10);
const REPORT_INTERVAL: Duration = Duration::from_secs(10);
const IDLE_PRUNE_INTERVAL: Duration = Duration::from_secs(300);
const TICK_DEADLINE: Duration = Duration::from_secs(2);
const RETRY_INTERVAL: Duration = Duration::from_secs(30);

macro_rules! labels {
    ($name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self { $( Self::$variant => $label ),+ }
            }

            fn parse(value: &str) -> Result<Self, Error> {
                match value { $( $label => Ok(Self::$variant), )+ _ => Err(Error::Configuration) }
            }
        }
    };
}

labels!(Metric {
    RuntimeFootprintBytes => "runtime_footprint_bytes",
    RuntimeThreads => "runtime_threads",
    RetiringWorkers => "retiring_workers",
    BlockingActiveWorkers => "blocking_active_workers",
    BlockingQueuedJobs => "blocking_queued_jobs",
    ReadActiveTasks => "read_active_tasks",
    ReadQueuedJobs => "read_queued_jobs",
    MoqCreditExhausted => "moq_credit_exhausted",
    RemoteReconnectDurationMicros => "remote_reconnect_duration_micros",
    CancelLatencyMicros => "cancel_latency_micros",
    RuntimeDescriptors => "runtime_descriptors",
    RuntimeSockets => "runtime_sockets",
    CoreActiveTasks => "core_active_tasks",
    CoreQueuedJobs => "core_queued_jobs",
    EventSubscribers => "event_subscribers",
    StoreActiveSnapshots => "store_active_snapshots",
    RuntimeRssBytes => "runtime_rss_bytes",
    RuntimeCpuMicros => "runtime_cpu_micros",
    CoreQueueWaitMicros => "core_queue_wait_micros",
    BlockingQueueWaitMicros => "blocking_queue_wait_micros",
    RpcReadMicros => "rpc_read_micros",
    RpcWriteMicros => "rpc_write_micros",
    MoqTransport => "moq_transport",
    RemoteConnection => "remote_connection",
    TranscriptCacheHit => "transcript_cache_hit",
    TranscriptProjectionMicros => "transcript_projection_micros",
    TranscriptRowsDecoded => "transcript_rows_decoded",
    TranscriptPrepareMicros => "transcript_prepare_micros",
    TranscriptRetiredRows => "transcript_retired_rows",
    TranscriptRetiredDisplayBytes => "transcript_retired_display_bytes",
    TranscriptSnapshotReadMicros => "transcript_snapshot_read_micros",
    TranscriptSnapshotSerializeMicros => "transcript_snapshot_serialize_micros",
    TranscriptExportWorkMicros => "transcript_export_work_micros",
    TranscriptExportSerializeMicros => "transcript_export_serialize_micros",
    TranscriptExportBytes => "transcript_export_bytes",
    TranscriptSnapshotBytes => "transcript_snapshot_bytes",
    TranscriptSessionBytes => "transcript_session_bytes",
    TranscriptResidentBytes => "transcript_resident_bytes",
    TranscriptDirtyKeys => "transcript_dirty_keys",
    TranscriptProjectionLagMicros => "transcript_projection_lag_micros",
    TranscriptColdWindow => "transcript_cold_window",
    TranscriptReplacementReclaimedBytes => "transcript_replacement_reclaimed_bytes",
    TranscriptConditionalMatch => "transcript_conditional_match",
    TranscriptSegmentNoPayload => "transcript_segment_no_payload",
    SessionViewCacheHit => "session_view_cache_hit",
    SessionViewCacheEviction => "session_view_cache_eviction",
    SessionViewCachedBytes => "session_view_cached_bytes",
    SessionViewStoreRows => "session_view_store_rows",
    EventPublicationMicros => "event_publication_micros",
    EventSubscriberLagMicros => "event_subscriber_lag_micros",
    EventSubscriberDepth => "event_subscriber_depth",
    EventSubscriberOverflow => "event_subscriber_overflow",
    StoreCommitOverlap => "store_commit_overlap",
    ProjectionLag => "projection_lag",
    ProjectionWorkMicros => "projection_work_micros",
    StoreReadMicros => "store_read_micros",
    StoreWriteMicros => "store_write_micros",
    StoreCommitReceiptMicros => "store_commit_receipt_micros",
    StoreDispatchMicros => "store_dispatch_micros",
    StoreObserverLagMicros => "store_observer_lag_micros",
    StoreBytes => "store_bytes",
    AgentTask => "agent_task",
    ToolMicros => "tool_micros",
    AutonomyDecision => "autonomy_decision",
    MoqEventFragmented => "moq_event_fragmented",
    MoqTrackBackpressure => "moq_track_backpressure",
    RemoteReconciliation => "remote_reconciliation",
    RecallRankMicros => "recall_rank_micros",
    RecallIndexSyncMicros => "recall_index_sync_micros",
    RecallRankedCandidates => "recall_ranked_candidates",
    RecallTopBm25Milliscore => "recall_top_bm25_milliscore",
    RecallTopCosineMilliscore => "recall_top_cosine_milliscore",
    HarnessPrepareMicros => "harness_prepare_micros",
    HarnessGuidanceBytes => "harness_guidance_bytes",
    RecallQueryEmbeddingMicros => "recall_query_embedding_micros",
    RecallSemanticScoringMicros => "recall_semantic_scoring_micros",
    RecallSemanticEligibleDocuments => "recall_semantic_eligible_documents",
    RecallSemanticScoredDocuments => "recall_semantic_scored_documents",
    RecallWork => "recall_work",
    RecallQueryMicros => "recall_query_micros",
    RecallOpportunity => "recall_opportunity",
    RecallContextTokens => "recall_context_tokens",
    CompactionHelperPasses => "compaction_helper_passes",
    CompactionLocalFallback => "compaction_local_fallback",
    CompactionActivationRetry => "compaction_activation_retry",
    CompactionSourceBytes => "compaction_source_bytes",
    CompactionQueueMicros => "compaction_queue_micros",
    HarnessEvaluation => "harness_evaluation",
    ProviderInputTokens => "provider_input_tokens",
    ProviderOutputTokens => "provider_output_tokens",
    ProviderCacheReadTokens => "provider_cache_read_tokens",
    ProviderCacheWriteTokens => "provider_cache_write_tokens",
    ProviderCacheHit => "provider_cache_hit",
    ProviderRetentionSeconds => "provider_retention_seconds",
    ProviderEstimatedMicrousd => "provider_estimated_microusd",
    ProviderQuotaUsedBps => "provider_quota_used_bps",
    ProviderQuotaRefresh => "provider_quota_refresh",
    QuotaModelFallback => "quota_model_fallback",
    ModelFallback => "model_fallback",
    RecallMicros => "recall_micros",
    CompactionMicros => "compaction_micros",
    PredictionMicros => "prediction_micros",
    TuiRenderMicros => "tui_render_micros",
    RuntimeStall => "runtime_stall",
    CoreReactorHeartbeatAgeMicros => "core_reactor_heartbeat_age_micros",
    ReadReactorHeartbeatAgeMicros => "read_reactor_heartbeat_age_micros",
    MemoryTransition => "memory_transition",
    AnalyticsQueryMicros => "analytics_query_micros",
    AnalyticsRebuild => "analytics_rebuild",
    AnalyticsDatabaseBytes => "analytics_database_bytes",
    AnalyticsWalBytes => "analytics_wal_bytes",
    AnalyticsMemoryBytes => "analytics_memory_bytes",
    AnalyticsSpillBytes => "analytics_spill_bytes",
    AnalyticsQueueLagMicros => "analytics_queue_lag_micros",
    AnalyticsQueueDepth => "analytics_queue_depth",
    AnalyticsQueueDrops => "analytics_queue_drops",
    MediaFlowIncludedEstimateCredits => "media_flow_included_estimate_credits",
    MediaFlowItemConfirmedCredits => "media_flow_item_confirmed_credits",
    MediaWidthPixels => "media_width_pixels",
    MediaHeightPixels => "media_height_pixels",
    MediaDurationMs => "media_duration_ms",
    MediaBytes => "media_bytes",
    MediaInputTokens => "media_input_tokens",
    MediaOutputTokens => "media_output_tokens",
    MediaTotalTokens => "media_total_tokens",
    MediaResults => "media_results",
    MediaCompleted => "media_completed",
    MediaCancelled => "media_cancelled",
    MediaInterrupted => "media_interrupted",
    MediaUncertain => "media_uncertain",
    MediaFailureAccess => "media_failure_access",
    MediaFailureQuota => "media_failure_quota",
    MediaFailurePolicy => "media_failure_policy",
    MediaFailureProvider => "media_failure_provider",
    MediaFailureVerification => "media_failure_verification",
    MediaFailureStorage => "media_failure_storage",
    MediaFailureTimeout => "media_failure_timeout",
    AnalyticsExecutionMicros => "analytics_execution_micros",
});

labels!(Outcome {
    Ok => "ok",
    Failed => "failed",
    Cancelled => "cancelled",
    Busy => "busy",
    Timeout => "timeout",
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ProviderRoute {
    OpenaiApi = 1,
    Codex = 5,
    AnthropicApi = 9,
    ClaudeCode = 13,
    GeminiApi = 17,
    Antigravity = 21,
}
impl ProviderRoute {
    const CONTEXT_BASE: u16 = 101;

    pub fn context(self, recall: Option<bool>, harness: Option<bool>) -> u16 {
        let group = match (recall, harness) {
            (Some(r), Some(h)) => u16::from(r) + 2 * u16::from(h),
            _ => 4,
        };
        Self::CONTEXT_BASE + (self as u16 - 1) / 4 * 5 + group
    }
    fn label(workload: u16) -> Option<&'static str> {
        macro_rules! cohorts {
            ($($route:literal),+) => {{
                if let Some(index) = workload.checked_sub(Self::CONTEXT_BASE) {
                    [$(concat!($route,"_v2_neither"), concat!($route,"_v2_recall"), concat!($route,"_v2_harness"), concat!($route,"_v2_both"), concat!($route,"_v2_unknown")),+]
                        .get(usize::from(index)).copied()
                } else {
                    [$($route, concat!($route,"_recall"), concat!($route,"_harness"), concat!($route,"_recall_harness")),+]
                        .get(usize::from(workload.checked_sub(1)?)).copied()
                }
            }};
        }
        cohorts!(
            "openai_api",
            "codex",
            "anthropic_api",
            "claude_code",
            "gemini_api",
            "antigravity"
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum MediaCohort {
    GptImageGenerate = 1,
    GptImageEdit,
    NanoBananaGenerate,
    NanoBananaEdit,
    OmniGenerate,
    OmniAnimate,
    OmniReference,
    OmniEdit,
    OmniExtend,
    VeoGenerate,
    VeoAnimate,
    VeoReference,
}

impl MediaCohort {
    pub fn record(self, metric: Metric, value: u64, outcome: Outcome) {
        record_workload(metric, value, outcome, self as u16, 0);
    }

    fn label(workload: u16) -> Option<&'static str> {
        [
            "gpt_image_generate",
            "gpt_image_edit",
            "nano_banana_generate",
            "nano_banana_edit",
            "flow_omni_flash_1_2_generate",
            "flow_omni_flash_1_2_animate",
            "flow_omni_flash_1_2_reference",
            "flow_omni_flash_1_2_edit",
            "flow_omni_flash_1_2_extend",
            "flow_veo_3_1_lite_generate",
            "flow_veo_3_1_lite_animate",
            "flow_veo_3_1_lite_reference",
        ]
        .get(usize::from(workload.checked_sub(1)?))
        .copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum TranscriptColdReason {
    Cold = 1,
    Overflow = 2,
    Fence = 3,
}

impl TranscriptColdReason {
    pub fn record(self) {
        record_workload(Metric::TranscriptColdWindow, 1, Outcome::Ok, self as u16, 0);
    }

    fn label(workload: u16) -> Option<&'static str> {
        match workload {
            1 => Some("cold"),
            2 => Some("overflow"),
            3 => Some("fence"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum TranscriptSnapshotCohort {
    LocalNewest = 1,
    RemoteNewest = 2,
    LocalOlder = 3,
    RemoteOlder = 4,
}

impl TranscriptSnapshotCohort {
    pub const fn new(remote: bool, older: bool) -> Self {
        match (remote, older) {
            (false, false) => Self::LocalNewest,
            (true, false) => Self::RemoteNewest,
            (false, true) => Self::LocalOlder,
            (true, true) => Self::RemoteOlder,
        }
    }

    pub fn record(self, metric: Metric, value: u64, outcome: Outcome) {
        record_workload(metric, value, outcome, self as u16, 0);
    }

    fn label(workload: u16) -> Option<&'static str> {
        match workload {
            1 => Some("local_newest"),
            2 => Some("remote_newest"),
            3 => Some("local_older"),
            4 => Some("remote_older"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum TranscriptExportCohort {
    Local = 1,
    Remote = 2,
}

impl TranscriptExportCohort {
    pub const fn new(remote: bool) -> Self {
        if remote { Self::Remote } else { Self::Local }
    }

    pub fn record(self, metric: Metric, value: u64, outcome: Outcome) {
        record_workload(metric, value, outcome, self as u16, 0);
    }

    fn label(workload: u16) -> Option<&'static str> {
        match workload {
            1 => Some("local"),
            2 => Some("remote"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncidentClass {
    Resource,
    Provider,
    Runtime,
    Queue,
    Rpc,
    Transport,
    Projection,
    Store,
    Agent,
    Rendering,
    Analytics,
}

impl IncidentClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Resource => "resource",
            Self::Provider => "provider",
            Self::Runtime => "runtime",
            Self::Queue => "queue",
            Self::Rpc => "rpc",
            Self::Transport => "transport",
            Self::Projection => "projection",
            Self::Store => "store",
            Self::Agent => "agent",
            Self::Rendering => "rendering",
            Self::Analytics => "analytics",
        }
    }
}

impl Metric {
    const COUNT: usize = Self::AnalyticsExecutionMicros as usize + 1;

    pub const fn unit(self) -> &'static str {
        match self {
            Self::MediaFlowIncludedEstimateCredits | Self::MediaFlowItemConfirmedCredits => {
                "credits"
            }
            Self::MediaWidthPixels | Self::MediaHeightPixels => "pixels",
            Self::MediaDurationMs => "milliseconds",
            Self::MediaBytes
            | Self::TranscriptRetiredDisplayBytes
            | Self::TranscriptExportBytes
            | Self::TranscriptReplacementReclaimedBytes
            | Self::TranscriptSessionBytes
            | Self::TranscriptResidentBytes
            | Self::TranscriptSnapshotBytes
            | Self::HarnessGuidanceBytes
            | Self::RuntimeRssBytes
            | Self::RuntimeFootprintBytes
            | Self::SessionViewCachedBytes
            | Self::StoreBytes
            | Self::AnalyticsDatabaseBytes
            | Self::AnalyticsWalBytes
            | Self::AnalyticsMemoryBytes
            | Self::AnalyticsSpillBytes
            | Self::CompactionSourceBytes => "bytes",
            Self::TranscriptPrepareMicros
            | Self::CoreReactorHeartbeatAgeMicros
            | Self::ReadReactorHeartbeatAgeMicros
            | Self::TranscriptExportWorkMicros
            | Self::TranscriptExportSerializeMicros
            | Self::TranscriptSnapshotSerializeMicros
            | Self::TranscriptProjectionLagMicros
            | Self::TranscriptProjectionMicros
            | Self::TranscriptSnapshotReadMicros
            | Self::RecallQueryEmbeddingMicros
            | Self::RecallSemanticScoringMicros
            | Self::RecallRankMicros
            | Self::RecallIndexSyncMicros
            | Self::HarnessPrepareMicros
            | Self::RuntimeCpuMicros
            | Self::CoreQueueWaitMicros
            | Self::BlockingQueueWaitMicros
            | Self::RpcReadMicros
            | Self::RpcWriteMicros
            | Self::EventPublicationMicros
            | Self::EventSubscriberLagMicros
            | Self::ProjectionWorkMicros
            | Self::StoreReadMicros
            | Self::StoreWriteMicros
            | Self::StoreCommitReceiptMicros
            | Self::StoreDispatchMicros
            | Self::StoreObserverLagMicros
            | Self::ToolMicros
            | Self::RecallQueryMicros
            | Self::RecallMicros
            | Self::CompactionMicros
            | Self::CompactionQueueMicros
            | Self::PredictionMicros
            | Self::TuiRenderMicros
            | Self::AnalyticsQueryMicros
            | Self::AnalyticsRebuild
            | Self::AnalyticsQueueLagMicros
            | Self::AnalyticsExecutionMicros
            | Self::RemoteReconnectDurationMicros
            | Self::CancelLatencyMicros => "microseconds",
            Self::MediaInputTokens
            | Self::MediaOutputTokens
            | Self::MediaTotalTokens
            | Self::RecallContextTokens
            | Self::ProviderInputTokens
            | Self::ProviderOutputTokens
            | Self::ProviderCacheReadTokens
            | Self::ProviderCacheWriteTokens => "tokens",
            Self::ProviderRetentionSeconds => "seconds",
            Self::ProviderEstimatedMicrousd => "micro_usd",
            Self::ProviderQuotaUsedBps => "basis_points",

            Self::RecallTopBm25Milliscore => "bm25_x1000",
            Self::RecallTopCosineMilliscore => "cosine_plus_one_x1000",
            Self::MediaResults
            | Self::MediaCompleted
            | Self::MediaCancelled
            | Self::MediaInterrupted
            | Self::MediaUncertain
            | Self::MediaFailureAccess
            | Self::MediaFailureQuota
            | Self::MediaFailurePolicy
            | Self::MediaFailureProvider
            | Self::MediaFailureVerification
            | Self::MediaFailureStorage
            | Self::MediaFailureTimeout
            | Self::RuntimeThreads
            | Self::RetiringWorkers
            | Self::BlockingActiveWorkers
            | Self::BlockingQueuedJobs
            | Self::ReadActiveTasks
            | Self::ReadQueuedJobs
            | Self::MoqCreditExhausted
            | Self::RuntimeDescriptors
            | Self::RuntimeSockets
            | Self::CoreActiveTasks
            | Self::CoreQueuedJobs
            | Self::EventSubscribers
            | Self::StoreActiveSnapshots
            | Self::TranscriptRetiredRows
            | Self::TranscriptCacheHit
            | Self::TranscriptConditionalMatch
            | Self::TranscriptSegmentNoPayload
            | Self::TranscriptDirtyKeys
            | Self::TranscriptColdWindow
            | Self::TranscriptRowsDecoded
            | Self::RecallSemanticEligibleDocuments
            | Self::RecallSemanticScoredDocuments
            | Self::RecallRankedCandidates
            | Self::MoqEventFragmented
            | Self::MoqTrackBackpressure
            | Self::RemoteReconciliation
            | Self::RecallWork
            | Self::RecallOpportunity
            | Self::CompactionHelperPasses
            | Self::CompactionLocalFallback
            | Self::CompactionActivationRetry
            | Self::HarnessEvaluation
            | Self::ProviderCacheHit
            | Self::ProviderQuotaRefresh
            | Self::QuotaModelFallback
            | Self::ModelFallback
            | Self::MoqTransport
            | Self::RemoteConnection
            | Self::SessionViewCacheHit
            | Self::SessionViewCacheEviction
            | Self::SessionViewStoreRows
            | Self::EventSubscriberDepth
            | Self::EventSubscriberOverflow
            | Self::StoreCommitOverlap
            | Self::ProjectionLag
            | Self::AgentTask
            | Self::AutonomyDecision
            | Self::RuntimeStall
            | Self::MemoryTransition
            | Self::AnalyticsQueueDrops
            | Self::AnalyticsQueueDepth => "count",
        }
    }

    const fn incident_class(self) -> IncidentClass {
        match self {
            Self::RuntimeFootprintBytes
            | Self::RuntimeThreads
            | Self::RetiringWorkers
            | Self::BlockingActiveWorkers
            | Self::ReadActiveTasks
            | Self::RuntimeDescriptors
            | Self::RuntimeSockets
            | Self::CoreActiveTasks
            | Self::CoreQueuedJobs
            | Self::EventSubscribers
            | Self::StoreActiveSnapshots
            | Self::RuntimeRssBytes
            | Self::RuntimeCpuMicros
            | Self::MemoryTransition => IncidentClass::Resource,
            Self::RuntimeStall
            | Self::CoreReactorHeartbeatAgeMicros
            | Self::ReadReactorHeartbeatAgeMicros => IncidentClass::Runtime,
            Self::MediaFlowIncludedEstimateCredits
            | Self::MediaFlowItemConfirmedCredits
            | Self::MediaWidthPixels
            | Self::MediaHeightPixels
            | Self::MediaDurationMs
            | Self::MediaBytes
            | Self::MediaInputTokens
            | Self::MediaOutputTokens
            | Self::MediaTotalTokens
            | Self::MediaResults
            | Self::MediaCompleted
            | Self::MediaCancelled
            | Self::MediaInterrupted
            | Self::MediaUncertain
            | Self::MediaFailureAccess
            | Self::MediaFailureQuota
            | Self::MediaFailurePolicy
            | Self::MediaFailureProvider
            | Self::MediaFailureVerification
            | Self::MediaFailureStorage
            | Self::MediaFailureTimeout
            | Self::ProviderInputTokens
            | Self::ProviderOutputTokens
            | Self::ProviderCacheReadTokens
            | Self::ProviderCacheWriteTokens
            | Self::ProviderCacheHit
            | Self::ProviderRetentionSeconds
            | Self::ProviderEstimatedMicrousd
            | Self::ProviderQuotaUsedBps
            | Self::QuotaModelFallback
            | Self::ProviderQuotaRefresh
            | Self::ModelFallback => IncidentClass::Provider,
            Self::CoreQueueWaitMicros
            | Self::BlockingQueueWaitMicros
            | Self::BlockingQueuedJobs
            | Self::ReadQueuedJobs => IncidentClass::Queue,
            Self::RpcReadMicros | Self::RpcWriteMicros | Self::CancelLatencyMicros => {
                IncidentClass::Rpc
            }
            Self::MoqEventFragmented
            | Self::MoqTrackBackpressure
            | Self::MoqCreditExhausted
            | Self::RemoteReconciliation
            | Self::RemoteReconnectDurationMicros
            | Self::MoqTransport
            | Self::RemoteConnection => IncidentClass::Transport,
            Self::TranscriptPrepareMicros
            | Self::TranscriptRetiredRows
            | Self::TranscriptRetiredDisplayBytes
            | Self::TranscriptExportWorkMicros
            | Self::TranscriptExportSerializeMicros
            | Self::TranscriptExportBytes
            | Self::TranscriptCacheHit
            | Self::TranscriptConditionalMatch
            | Self::TranscriptSegmentNoPayload
            | Self::TranscriptReplacementReclaimedBytes
            | Self::TranscriptSessionBytes
            | Self::TranscriptResidentBytes
            | Self::TranscriptDirtyKeys
            | Self::TranscriptProjectionLagMicros
            | Self::TranscriptColdWindow
            | Self::TranscriptProjectionMicros
            | Self::TranscriptRowsDecoded
            | Self::TranscriptSnapshotReadMicros
            | Self::TranscriptSnapshotSerializeMicros
            | Self::TranscriptSnapshotBytes
            | Self::ProjectionLag
            | Self::SessionViewCacheHit
            | Self::SessionViewCacheEviction
            | Self::SessionViewCachedBytes
            | Self::SessionViewStoreRows
            | Self::EventPublicationMicros
            | Self::EventSubscriberLagMicros
            | Self::EventSubscriberDepth
            | Self::EventSubscriberOverflow
            | Self::ProjectionWorkMicros => IncidentClass::Projection,
            Self::StoreCommitOverlap
            | Self::StoreReadMicros
            | Self::StoreWriteMicros
            | Self::StoreCommitReceiptMicros
            | Self::StoreDispatchMicros
            | Self::StoreObserverLagMicros
            | Self::StoreBytes => IncidentClass::Store,
            Self::RecallQueryEmbeddingMicros
            | Self::RecallSemanticScoringMicros
            | Self::RecallSemanticEligibleDocuments
            | Self::RecallSemanticScoredDocuments
            | Self::RecallRankMicros
            | Self::RecallIndexSyncMicros
            | Self::RecallRankedCandidates
            | Self::RecallTopBm25Milliscore
            | Self::RecallTopCosineMilliscore
            | Self::HarnessPrepareMicros
            | Self::HarnessGuidanceBytes
            | Self::RecallWork
            | Self::RecallOpportunity
            | Self::RecallContextTokens
            | Self::CompactionHelperPasses
            | Self::CompactionLocalFallback
            | Self::CompactionActivationRetry
            | Self::HarnessEvaluation
            | Self::AgentTask
            | Self::ToolMicros
            | Self::AutonomyDecision
            | Self::RecallQueryMicros
            | Self::RecallMicros
            | Self::CompactionMicros
            | Self::CompactionSourceBytes
            | Self::CompactionQueueMicros
            | Self::PredictionMicros => IncidentClass::Agent,
            Self::TuiRenderMicros => IncidentClass::Rendering,
            Self::AnalyticsQueryMicros
            | Self::AnalyticsRebuild
            | Self::AnalyticsDatabaseBytes
            | Self::AnalyticsWalBytes
            | Self::AnalyticsMemoryBytes
            | Self::AnalyticsSpillBytes
            | Self::AnalyticsQueueLagMicros
            | Self::AnalyticsQueueDrops
            | Self::AnalyticsQueueDepth
            | Self::AnalyticsExecutionMicros => IncidentClass::Analytics,
        }
    }
}

#[derive(Debug)]
pub struct Report {
    pub generated_at_ms: u64,
    pub window_start_ms: u64,
    pub runtime_generation: u64,
    pub version: String,
    pub build: String,
    pub dropped_samples: u64,
    pub rows: Vec<MetricSummary>,
    pub incidents: Vec<Incident>,
    pub regressions: Vec<Regression>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rpc {
    pub operation: u32,
    pub remote: bool,
}

impl Rpc {
    const PAGE: u16 = 4096;
    const MAX: u16 = 4 * Self::PAGE;

    pub fn encode(self) -> Option<u16> {
        let index = u16::try_from(self.operation).ok()?.checked_sub(1)?;
        (index < 2 * Self::PAGE).then(|| {
            1 + index % Self::PAGE
                + (2 * (index / Self::PAGE) + u16::from(self.remote)) * Self::PAGE
        })
    }
    fn decode(workload: u16) -> Option<Self> {
        if !(1..=Self::MAX).contains(&workload) {
            return None;
        }
        let index = workload - 1;
        Some(Self {
            operation: u32::from(1 + index % Self::PAGE + (index / (2 * Self::PAGE)) * Self::PAGE),
            remote: !(index / Self::PAGE).is_multiple_of(2),
        })
    }
}

#[derive(Debug)]
pub struct MetricSummary {
    pub rpc: Option<Rpc>,
    pub last_observed_at_ms: u64,
    pub cohort: Option<&'static str>,
    pub metric: Metric,
    pub samples: u64,
    pub failures: u64,
    pub mean: f64,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
    pub p99: Option<f64>,
}

#[derive(Debug)]
pub struct Incident {
    pub metric: Metric,
    pub outcome: Outcome,
    pub class: IncidentClass,
    pub at_ms: u64,
    pub preceding_samples: u64,
    pub key_matches: u64,
    pub occurrences: u64,
}

#[derive(Debug)]
pub struct Regression {
    pub metric: Metric,
    pub workload: Option<u16>,
    pub baseline_version: String,
    pub baseline_build: String,
    pub baseline_samples: u64,
    pub current_samples: u64,
    pub matched_hours: u64,
    pub change_fraction: f64,
}

static CAPTURE: RwLock<Option<Arc<Capture>>> = RwLock::new(None);

pub fn recording() -> bool {
    CAPTURE.try_read().is_ok_and(|capture| capture.is_some())
}

pub fn latest() -> Option<Arc<Report>> {
    let capture = CAPTURE.try_read().ok()?.as_ref()?.clone();
    capture.report.try_read().ok()?.clone()
}

pub fn record(metric: Metric, value: u64, outcome: Outcome) {
    #[cfg(test)]
    tests::record_phase(metric);
    record_workload(metric, value, outcome, 0, 0);
}

pub fn record_keyed(metric: Metric, value: u64, outcome: Outcome, key: u64) {
    record_workload(metric, value, outcome, 0, key);
}

pub fn record_workload(metric: Metric, value: u64, outcome: Outcome, workload: u16, key: u64) {
    if let Ok(guard) = CAPTURE.try_read()
        && let Some(capture) = guard.as_ref()
    {
        capture.enqueue(Sample {
            at_ms: wall_ms(),
            captured: Instant::now(),
            metric,
            value,
            outcome,
            workload: if (workload <= 8192
                || matches!(metric, Metric::RpcReadMicros | Metric::RpcWriteMicros)
                    && workload <= Rpc::MAX)
                && (metric != Metric::TranscriptColdWindow || (1..=3).contains(&workload))
            {
                workload
            } else {
                0
            },
            key,
        });
    }
}

#[derive(Clone, Copy)]
struct Sample {
    at_ms: u64,
    captured: Instant,
    metric: Metric,
    value: u64,
    outcome: Outcome,
    workload: u16,
    key: u64,
}

struct Capture {
    sender: mpsc::SyncSender<Option<Sample>>,
    depth: AtomicUsize,
    dropped: AtomicU64,
    report: RwLock<Option<Arc<Report>>>,
}

impl Capture {
    fn new() -> (Arc<Self>, mpsc::Receiver<Option<Sample>>) {
        let (sender, receiver) = mpsc::sync_channel(QUEUE_LIMIT);
        (
            Arc::new(Self {
                sender,
                depth: AtomicUsize::new(0),
                dropped: AtomicU64::new(0),
                report: RwLock::new(None),
            }),
            receiver,
        )
    }

    fn enqueue(&self, sample: Sample) {
        self.depth.fetch_add(1, Ordering::Relaxed);
        if self.sender.try_send(Some(sample)).is_err() {
            self.depth.fetch_sub(1, Ordering::Relaxed);
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Clone)]
pub(super) struct Identity {
    version: String,
    build: String,
}

impl Identity {
    pub(super) fn new(version: &str, build: &str) -> Option<Self> {
        let valid = |s: &str| {
            s.len() <= 64
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
        };
        (valid(version) && !version.is_empty() && valid(build)).then(|| Self {
            version: version.to_owned(),
            build: build.to_owned(),
        })
    }
}

struct RateLimit {
    slots: [(u64, [u8; 2]); Metric::COUNT],
}

impl Default for RateLimit {
    fn default() -> Self {
        Self {
            slots: [(0, [0; 2]); Metric::COUNT],
        }
    }
}

impl RateLimit {
    fn admit(&mut self, sample: &Sample) -> bool {
        let minute = sample.at_ms / MINUTE_MS;
        let (active, counts) = &mut self.slots[sample.metric as usize];
        if minute < *active {
            return false;
        }
        if minute > *active {
            (*active, *counts) = (minute, [0; 2]);
        }
        let failed = usize::from(sample.outcome != Outcome::Ok);
        if counts[failed] >= [8, 4][failed] {
            return false;
        }
        counts[failed] += 1;
        true
    }
}

struct StoredSample {
    at_ms: u64,
    metric: Metric,
    outcome: Outcome,
    value: u64,
    workload: u16,
    preceding_samples: u64,
    key_matches: u64,
}

#[derive(Default)]
struct Evidence(VecDeque<Sample>);

impl Evidence {
    fn observe(&mut self, sample: Sample) -> StoredSample {
        let minute = Duration::from_secs(60);
        while self.0.len() >= EVIDENCE_LIMIT
            || self.0.front().is_some_and(|first| {
                sample.captured.saturating_duration_since(first.captured) > minute
            })
        {
            self.0.pop_front();
        }
        let (mut preceding_samples, mut key_matches) = (0, 0);
        if sample.outcome != Outcome::Ok || sample.metric == Metric::MemoryTransition {
            for earlier in &self.0 {
                if earlier.captured > sample.captured
                    || sample.captured.duration_since(earlier.captured) > minute
                {
                    continue;
                }
                let same_key = sample.key != 0 && sample.key == earlier.key;
                key_matches += u64::from(same_key);
                preceding_samples += u64::from(
                    same_key || earlier.metric.incident_class() == sample.metric.incident_class(),
                );
            }
        }
        self.0.push_back(sample);
        StoredSample {
            at_ms: sample.at_ms,
            metric: sample.metric,
            outcome: sample.outcome,
            value: sample.value,
            workload: sample.workload,
            preceding_samples,
            key_matches,
        }
    }
}

pub(super) struct Stop {
    requested: AtomicBool,
    active: Mutex<Option<Cancellation>>,
    capture: Arc<Capture>,
    thread: std::sync::OnceLock<thread::Thread>,
}

pub(super) struct Worker {
    pub(super) stop: Arc<Stop>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub(super) fn start(
        root: PathBuf,
        lease: Arc<std::fs::File>,
        bytes: u64,
        identity: Identity,
        watchdog: Arc<Watchdog>,
    ) -> Result<Self, Error> {
        let (capture, samples) = Capture::new();
        let stop = Arc::new(Stop {
            requested: AtomicBool::new(false),
            active: Mutex::default(),
            capture: capture.clone(),
            thread: std::sync::OnceLock::new(),
        });
        let runner_stop = stop.clone();
        let thread = thread::Builder::new()
            .name("ycoding-analytics-operations".into())
            .stack_size(super::REPORT_STACK_BYTES)
            .spawn(move || {
                let _lease = lease;
                super::numeric::contain_thread();
                run(
                    &root,
                    bytes,
                    identity,
                    &watchdog,
                    &runner_stop,
                    &runner_stop.capture,
                    samples,
                );
            })?;
        let _ = stop.thread.set(thread.thread().clone());
        *CAPTURE.write().unwrap_or_else(|error| error.into_inner()) = Some(capture);
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Stop {
    pub(super) fn request(&self) {
        if self.requested.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut active = CAPTURE.write().unwrap_or_else(|error| error.into_inner());
        if active
            .as_ref()
            .is_some_and(|capture| Arc::ptr_eq(capture, &self.capture))
        {
            active.take();
        }
        drop(active);
        let _ = self.capture.sender.try_send(None);
        if let Some(cancellation) = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            cancellation.cancel();
        }
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.request();
        let Some(thread) = self.thread.take() else {
            return;
        };
        while !thread.is_finished() && super::numeric::aborted_at().is_none() {
            thread::sleep(JOIN_POLL);
        }
        if thread.is_finished() && thread.join().is_err() {
            tracing::error!("operational analytics worker panicked");
        }
    }
}

#[cfg(test)]
pub(super) static ABORT_WHILE_CLOSING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn run(
    root: &Path,
    bytes: u64,
    identity: Identity,
    watchdog: &Watchdog,
    stop: &Stop,
    capture: &Capture,
    samples: mpsc::Receiver<Option<Sample>>,
) {
    let boot_ms = wall_ms();
    let mut history = None;
    let mut rate = RateLimit::default();
    let mut evidence = Evidence::default();
    let mut next_open = Instant::now();
    let mut next_report = next_open;
    let mut next_prune = next_open;
    let mut diagnostic = Vec::new();
    let mut previous_drops = 0;
    let mut history_drops = 0_u64;
    let mut previous_issue = None;
    let mut queue_lag = None::<u64>;
    let mut batch = Vec::with_capacity(BATCH_LIMIT);
    let mut has_pending_activity = true;
    while !stop.requested.load(Ordering::Acquire) {
        let mut first = None;
        if diagnostic.is_empty() && capture.depth.load(Ordering::Relaxed) == 0 {
            let due = if history.is_some() {
                if has_pending_activity {
                    next_prune.min(next_report)
                } else {
                    next_prune
                }
            } else {
                next_open
            };
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                match samples.recv_timeout(wait) {
                    Ok(Some(sample)) => first = Some(sample),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        let began = Instant::now();
        let now = wall_ms();
        let depth = capture.depth.load(Ordering::Relaxed).min(QUEUE_LIMIT);
        batch.clear();
        let mut lost = 0;
        let mut external_samples = false;
        for (sample, queued) in diagnostic
            .drain(..)
            .map(|sample| (sample, false))
            .chain(
                first
                    .into_iter()
                    .chain(samples.try_iter().flatten())
                    .map(|sample| (sample, true)),
            )
            .take(BATCH_LIMIT)
        {
            if queued {
                external_samples = true;
                capture.depth.fetch_sub(1, Ordering::Relaxed);
                queue_lag = Some(
                    queue_lag
                        .unwrap_or(0)
                        .max(micros(sample.captured.elapsed())),
                );
            }
            if sample.at_ms < now.saturating_sub(DAY_MS) || !rate.admit(&sample) {
                lost += 1;
                continue;
            }
            batch.push(evidence.observe(sample));
        }
        if external_samples {
            has_pending_activity = true;
        }
        let report_due = has_pending_activity && began >= next_report;
        let prune_due = history.is_some() && began >= next_prune;
        if history.is_some() && batch.is_empty() && !report_due && !prune_due {
            continue;
        }
        let cancellation = Cancellation::default();
        {
            let mut active = stop
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if stop.requested.load(Ordering::Acquire) {
                break;
            }
            *active = Some(cancellation.clone());
        }
        let deadline = began + TICK_DEADLINE;
        let guard = watchdog.arm(cancellation.clone(), deadline);
        let mut recorded = false;
        let mut published_report = false;
        let result = (|| -> Result<(), Error> {
            cancellation.enter(Phase::Operations, None, deadline)?;
            if history.is_none() && began >= next_open {
                next_open = began + RETRY_INTERVAL;
                history = Some(history::History::open(root, bytes, &identity, boot_ms)?);
                next_report = began;
                has_pending_activity = true;
            }
            let db = history.as_mut().ok_or(Error::Unavailable)?;
            cancellation.attach(&db.connection);
            cancellation.check(deadline)?;
            if began >= next_prune {
                next_prune = began
                    + if db.prune(now)? {
                        PERIOD
                    } else {
                        IDLE_PRUNE_INTERVAL
                    };
            }
            cancellation.check(deadline)?;
            if !batch.is_empty() {
                let accepted = db.append(&batch)?;
                recorded = true;
                lost += (batch.len() - accepted) as u64;
                if accepted < batch.len() {
                    evidence.0.clear();
                }
            } else {
                recorded = true;
            }
            cancellation.check(deadline)?;
            if has_pending_activity && began >= next_report {
                let queue_dropped = capture.dropped.load(Ordering::Relaxed);
                let dropped = queue_dropped
                    .saturating_add(history_drops)
                    .saturating_add(lost);
                let report = db.report(now, dropped)?;
                cancellation.check(deadline)?;
                *capture
                    .report
                    .write()
                    .unwrap_or_else(|error| error.into_inner()) = Some(Arc::new(report));
                published_report = true;
                has_pending_activity = false;
                let mut observe = |metric, value| {
                    diagnostic.push(Sample {
                        at_ms: now,
                        captured: began,
                        metric,
                        value,
                        outcome: Outcome::Ok,
                        workload: 0,
                        key: 0,
                    })
                };
                observe(
                    Metric::AnalyticsQueueDrops,
                    queue_dropped.saturating_sub(previous_drops),
                );
                observe(Metric::AnalyticsQueueDepth, depth as u64);
                previous_drops = queue_dropped;
                if let Some(value) = queue_lag.take() {
                    observe(Metric::AnalyticsQueueLagMicros, value);
                }
                if let Ok(sizes) = db.sizes(root) {
                    for (metric, value) in sizes {
                        observe(metric, value);
                    }
                }
            }
            Ok(())
        })();
        let result = cancellation.check(deadline).and(result);
        let issue = match result.as_ref() {
            Ok(()) => None,
            Err(Error::Unavailable) => Some("unavailable"),
            Err(Error::StorageBudgetExceeded) => Some("storage_budget"),
            Err(Error::Deadline) => Some("deadline"),
            Err(Error::Cancelled) => Some("cancelled"),
            Err(_) => Some("native_failure"),
        };
        if let Some(reason) = issue
            && issue != previous_issue
            && !stop.requested.load(Ordering::Acquire)
        {
            tracing::warn!(reason, "Operational analytics tick failed");
        }
        if published_report || report_due {
            next_report = began + REPORT_INTERVAL;
        }
        if published_report || issue != previous_issue {
            diagnostic.push(Sample {
                at_ms: now,
                captured: began,
                metric: Metric::AnalyticsExecutionMicros,
                value: micros(began.elapsed()),
                outcome: match result {
                    Ok(()) => Outcome::Ok,
                    Err(Error::Deadline) => Outcome::Timeout,
                    Err(Error::Cancelled) => Outcome::Cancelled,
                    Err(Error::StorageBudgetExceeded | Error::Busy) => Outcome::Busy,
                    Err(_) => Outcome::Failed,
                },
                workload: 0,
                key: 0,
            });
        }
        previous_issue = issue;
        drop(guard);
        cancellation.finish();
        stop.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if !recorded {
            lost += batch.len() as u64;
            evidence.0.clear();
        }
        history_drops = history_drops.saturating_add(lost);
        if !stop.requested.load(Ordering::Acquire) && (!batch.is_empty() || !diagnostic.is_empty())
        {
            thread::park_timeout(PERIOD.saturating_sub(began.elapsed()));
        }
    }
    #[cfg(test)]
    if ABORT_WHILE_CLOSING.load(Ordering::Acquire) {
        thread::sleep(PERIOD / 4);
        super::numeric::report_abort(c"injected abort while closing".as_ptr());
        loop {
            thread::park();
        }
    }
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |value| value.as_millis() as u64)
}

fn micros(duration: Duration) -> u64 {
    duration.as_micros().try_into().unwrap_or(u64::MAX)
}
