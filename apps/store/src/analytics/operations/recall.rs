use super::{Metric, Outcome, record_workload};

macro_rules! workloads {
    ($name:ident, $($kind:ident = $code:literal => $label:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u16)]
        pub enum $name { $($kind = $code),+ }

        impl $name {
            fn label(workload: u16) -> Option<&'static str> {
                match workload {
                    $($code => Some($label),)+
                    _ => None,
                }
            }
        }
    };
}

workloads!(
    Work,
    CollectionScan = 1 => "collection_scan",
    ConceptParsed = 2 => "concept_parsed",
    DocumentProjected = 3 => "document_projected",
    CacheHit = 4 => "cache_hit",
    EventBatch = 5 => "event_batch",
    ReferenceRejected = 6 => "reference_rejected",
    Skipped = 7 => "skipped",
    Mention = 8 => "mention",
    Validation = 9 => "validation",
    QueueDepth = 10 => "embedding_queue_depth",
    Cancelled = 11 => "cancelled",
    Correction = 12 => "correction",
    ReconcileRequested = 13 => "reconcile_requested",
    ReconcileCoalesced = 14 => "reconcile_coalesced",
    ReconcileRecovered = 15 => "reconcile_recovered",
    ConstraintPrepared = 16 => "constraint_prepared",
    ConstraintWithheld = 17 => "constraint_withheld",
    OmittedRead = 18 => "omitted_read",
    ReferenceUsed = 19 => "reference_used",
    VerifiedWork = 20 => "verified_work",
    CorrectedReference = 21 => "corrected_reference",
    IndexInputBytes = 22 => "index_input_bytes",
    ValidationDenied = 23 => "validation_denied",
    ValidationConflict = 24 => "validation_conflict",
    ValidationInvalid = 25 => "validation_invalid",
    ReconcileDeferred = 26 => "reconcile_deferred",
);
impl Work {
    pub fn record(self, n: u64) {
        if n > 0 {
            record_workload(Metric::RecallWork, n, Outcome::Ok, self as u16, 0);
        }
    }
}
workloads!(
    Opportunity,
    Ineligible = 1 => "ineligible",
    OutOfBudget = 2 => "out_of_budget",
    NoMatch = 3 => "no_match",
    BelowThreshold = 4 => "below_threshold",
    Rejected = 5 => "rejected",
    Injected = 6 => "injected",
    Failed = 7 => "failed",
    ReplayDelivered = 8 => "replay_delivered",
    ReplayDropped = 9 => "replay_dropped",
);

workloads!(
    Context,
    AutomaticSkill = 1 => "automatic_skill",
    Replay = 2 => "replay",
    Delegated = 3 => "delegated",
    FreshMemory = 4 => "fresh_memory",
    Harness = 5 => "harness",
    Notice = 6 => "notice",
    Other = 7 => "other",
);

impl Opportunity {
    pub fn record(self) {
        let outcome = if self == Self::Failed {
            Outcome::Failed
        } else {
            Outcome::Ok
        };
        record_workload(Metric::RecallOpportunity, 1, outcome, self as u16, 0);
    }
}

impl Context {
    pub fn record(self, tokens: usize) {
        if tokens > 0 {
            record_workload(
                Metric::RecallContextTokens,
                tokens as u64,
                Outcome::Ok,
                self as u16,
                0,
            );
        }
    }
}

pub fn workload_label(metric: Metric, workload: u16) -> Option<&'static str> {
    match metric {
        Metric::RecallWork => Work::label(workload),
        Metric::RecallOpportunity => Opportunity::label(workload),
        Metric::RecallContextTokens => Context::label(workload),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recall_workloads_have_metric_specific_public_labels() {
        assert_eq!(
            workload_label(Metric::RecallOpportunity, Opportunity::NoMatch as u16),
            Some("no_match")
        );
        assert_eq!(
            workload_label(Metric::RecallContextTokens, Context::Replay as u16),
            Some("replay")
        );
        assert_eq!(
            workload_label(Metric::RecallWork, 1),
            Some("collection_scan")
        );
        assert_eq!(
            workload_label(Metric::RecallWork, 6),
            Some("reference_rejected")
        );
        assert_eq!(workload_label(Metric::RecallWork, u16::MAX), None);
        assert_eq!(workload_label(Metric::RecallMicros, 1), None);
        assert_eq!(workload_label(Metric::RecallContextTokens, 0), None);
        assert_eq!(workload_label(Metric::RecallOpportunity, u16::MAX), None);
    }
    #[test]
    fn background_receipts_distinguish_omission_use_validation_and_outcome() {
        let labels = [
            "reconcile_requested",
            "reconcile_coalesced",
            "reconcile_recovered",
            "constraint_prepared",
            "constraint_withheld",
            "omitted_read",
            "reference_used",
            "verified_work",
            "corrected_reference",
            "index_input_bytes",
            "validation_denied",
            "validation_conflict",
            "validation_invalid",
            "reconcile_deferred",
        ];
        for (code, label) in (13..).zip(labels) {
            assert_eq!(workload_label(Metric::RecallWork, code), Some(label));
            assert_eq!(workload_label(Metric::RecallOpportunity, code), None);
        }
    }
}
