use super::Metric;

pub fn workload_label(metric: Metric, workload: u16) -> Option<&'static str> {
    match metric {
        Metric::RecallWork => match workload {
            100 => Some("route_explicit_exact"),
            101 => Some("route_explicit_lexical"),
            102 => Some("route_explicit_hybrid"),
            103 => Some("route_identifier_exact"),
            104 => Some("route_identifier_lexical"),
            105 => Some("route_identifier_hybrid"),
            106 => Some("route_path_exact"),
            107 => Some("route_path_lexical"),
            108 => Some("route_path_hybrid"),
            109 => Some("route_error_exact"),
            110 => Some("route_error_lexical"),
            111 => Some("route_error_hybrid"),
            112 => Some("route_natural_exact"),
            113 => Some("route_natural_lexical"),
            114 => Some("route_natural_hybrid"),
            115 => Some("route_cross_language_exact"),
            116 => Some("route_cross_language_lexical"),
            117 => Some("route_cross_language_hybrid"),
            118 => Some("route_follow_up_exact"),
            119 => Some("route_follow_up_lexical"),
            120 => Some("route_follow_up_hybrid"),
            121 => Some("route_relationship_exact"),
            122 => Some("route_relationship_lexical"),
            123 => Some("route_relationship_hybrid"),
            _ => None,
        },
        Metric::RecallRankMicros | Metric::RecallRankedCandidates if workload >= 41 => {
            match workload {
                41 => Some("local_rerank_shadow"),
                42 => Some("local_rerank_selected"),
                43 => Some("local_rerank_policy_off"),
                44 => Some("local_rerank_cancelled"),
                45 => Some("local_rerank_timeout"),
                46 => Some("local_rerank_invalid"),
                47 => Some("local_rerank_limit"),
                48 => Some("local_rerank_no_competition"),
                49 => Some("local_rerank_insufficient"),
                50 => Some("local_rerank_nested"),
                _ => None,
            }
        }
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
    use super::super::history::group;
    use super::*;

    #[test]
    fn operational_history_keeps_routes_and_local_outcomes_separate() {
        let label = |metric, code| group(metric, code, None).unwrap().cohort;
        for code in 100..=123 {
            assert!(
                label(Metric::RecallWork, code)
                    .unwrap()
                    .starts_with("route_")
            );
            assert_eq!(label(Metric::RecallRankMicros, code), None);
            assert_eq!(label(Metric::RecallRankedCandidates, code), None);
        }
        for code in 41..=50 {
            let name = label(Metric::RecallRankMicros, code).unwrap();
            assert!(name.starts_with("local_rerank_"));
            assert_eq!(label(Metric::RecallRankedCandidates, code), Some(name));
            assert_eq!(label(Metric::RecallWork, code), None);
            assert_eq!(label(Metric::RecallQueryEmbeddingMicros, code), None);
        }
        for code in [40, 51, 99, 124, u16::MAX] {
            assert_eq!(label(Metric::RecallWork, code), None);
            assert_eq!(label(Metric::RecallRankMicros, code), None);
        }
    }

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
