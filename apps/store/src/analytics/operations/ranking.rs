use super::Metric;

pub fn workload_label(metric: Metric, workload: u16) -> Option<&'static str> {
    match metric {
        Metric::RecallIndexSyncMicros => match workload {
            1 => Some("memory"),
            2 => Some("skills"),
            _ => None,
        },
        Metric::RecallRankMicros
        | Metric::RecallRankedCandidates
        | Metric::RecallTopBm25Milliscore
        | Metric::RecallTopCosineMilliscore
        | Metric::RecallQueryEmbeddingMicros
        | Metric::RecallSemanticEligibleDocuments
        | Metric::RecallSemanticScoredDocuments
        | Metric::RecallSemanticScoringMicros => match workload {
            11 => Some("memory_ranked_semantic_not_needed"),
            12 => Some("memory_ranked_semantic_unavailable"),
            13 => Some("memory_ranked_semantic_used"),
            21 => Some("memory_auto_semantic_not_needed"),
            22 => Some("memory_auto_semantic_unavailable"),
            23 => Some("memory_auto_semantic_used"),
            31 => Some("skills_semantic_not_needed"),
            32 => Some("skills_semantic_unavailable"),
            33 => Some("skills_semantic_used"),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_workloads_are_metric_scoped() {
        assert_eq!(
            workload_label(Metric::RecallIndexSyncMicros, 1),
            Some("memory")
        );
        assert_eq!(
            workload_label(Metric::RecallRankMicros, 23),
            Some("memory_auto_semantic_used")
        );
        assert_eq!(
            workload_label(Metric::RecallRankedCandidates, 32),
            Some("skills_semantic_unavailable")
        );
        assert_eq!(workload_label(Metric::RecallIndexSyncMicros, 23), None);
        assert_eq!(workload_label(Metric::RecallRankMicros, 0), None);
    }
}
