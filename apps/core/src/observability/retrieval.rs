use crate::resources::recall::{
    candidate::{Retrieval, Semantic},
    router::{self, Fallback, Intent},
};
use std::time::Instant;
pub(crate) use ycoding_store::analytics::operations::recall::Work;
use ycoding_store::analytics::operations::{self, Metric, Outcome};

#[derive(Clone, Copy)]
pub(crate) enum Route {
    MemoryRanked,
    MemoryAuto,
    Skills,
}

fn routing_workload(intent: Intent, route: router::Route) -> u16 {
    let base = match intent {
        Intent::Explicit => 100,
        Intent::Identifier => 103,
        Intent::Path => 106,
        Intent::Error => 109,
        Intent::Natural => 112,
        Intent::CrossLanguage => 115,
        Intent::FollowUp => 118,
        Intent::Relationship => 121,
    };
    base + match route {
        router::Route::Exact => 0,
        router::Route::Lexical => 1,
        router::Route::Hybrid => 2,
    }
}

pub(crate) fn routing(plan: router::Plan) {
    let workload = routing_workload(plan.intent, plan.route);
    operations::record_workload(Metric::RecallWork, 1, Outcome::Ok, workload, 0);
}

pub(crate) enum LocalRerank {
    Shadow,
    Selected,
    PolicyOff,
    Cancelled,
    Fallback(Fallback),
    Nested,
}

impl LocalRerank {
    fn sample(self) -> (u16, Outcome) {
        match self {
            Self::Shadow => (41, Outcome::Ok),
            Self::Selected => (42, Outcome::Ok),
            Self::PolicyOff => (43, Outcome::Ok),
            Self::Cancelled => (44, Outcome::Cancelled),
            Self::Fallback(Fallback::Timeout) => (45, Outcome::Timeout),
            Self::Fallback(Fallback::Invalid) => (46, Outcome::Failed),
            Self::Fallback(Fallback::Limit) => (47, Outcome::Ok),
            Self::Fallback(Fallback::NoCompetition) => (48, Outcome::Ok),
            Self::Fallback(Fallback::Insufficient) => (49, Outcome::Ok),
            Self::Nested => (50, Outcome::Ok),
        }
    }
}

pub(crate) fn local_rerank(started: Instant, candidates: usize, status: LocalRerank) {
    let (workload, outcome) = status.sample();
    let micros = started.elapsed().as_micros().try_into().unwrap_or(u64::MAX);
    operations::record_workload(Metric::RecallRankMicros, micros, outcome, workload, 0);
    operations::record_workload(
        Metric::RecallRankedCandidates,
        candidates as u64,
        outcome,
        workload,
        0,
    );
}

pub(crate) fn sync(started: Instant, skills: bool, success: bool) {
    operations::record_workload(
        Metric::RecallIndexSyncMicros,
        started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
        if success {
            Outcome::Ok
        } else {
            Outcome::Failed
        },
        if skills { 2 } else { 1 },
        0,
    );
}

pub(crate) fn ranked(started: Instant, route: Route, result: &Retrieval) {
    let base = match route {
        Route::MemoryRanked => 10,
        Route::MemoryAuto => 20,
        Route::Skills => 30,
    };
    let workload = base
        + match result.signals.semantic {
            Semantic::NotNeeded => 1,
            Semantic::Unavailable => 2,
            Semantic::Used => 3,
        };
    let record =
        |metric, value| operations::record_workload(metric, value, Outcome::Ok, workload, 0);
    record(
        Metric::RecallRankMicros,
        started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64,
    );
    record(
        Metric::RecallRankedCandidates,
        result.candidates.len() as u64,
    );
    let score = result.signals.top_bm25;
    if result.signals.matched_terms > 0 && score.is_finite() && score >= 0.0 {
        record(
            Metric::RecallTopBm25Milliscore,
            (score * 1000.0).round() as u64,
        );
    }
    if let Some(score) = result.signals.top_cosine.and_then(cosine_milliscore) {
        record(Metric::RecallTopCosineMilliscore, score);
    }
    if let Some(micros) = result.signals.query_embedding_micros {
        operations::record_workload(
            Metric::RecallQueryEmbeddingMicros,
            micros,
            if result.signals.semantic == Semantic::Used {
                Outcome::Ok
            } else {
                Outcome::Failed
            },
            workload,
            0,
        );
    }
    if let Some(coverage) = result.signals.semantic_coverage {
        record(
            Metric::RecallSemanticEligibleDocuments,
            coverage.eligible_documents as u64,
        );
        record(
            Metric::RecallSemanticScoredDocuments,
            coverage.scored_documents as u64,
        );
        record(Metric::RecallSemanticScoringMicros, coverage.scoring_micros);
    }
}

fn cosine_milliscore(score: f32) -> Option<u64> {
    (score.is_finite() && (-1.0..=1.0).contains(&score))
        .then(|| ((f64::from(score) + 1.0) * 1000.0).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::{LocalRerank, Metric, Outcome, cosine_milliscore, routing_workload};
    use crate::resources::recall::router::{Fallback, Intent, Route};
    use ycoding_store::analytics::operations::ranking::workload_label;

    #[test]
    fn routing_diagnostics_have_distinct_bounded_public_cohorts() {
        assert_eq!(
            workload_label(Metric::RecallRankMicros, 23),
            Some("memory_auto_semantic_used")
        );
        assert_eq!(
            workload_label(Metric::RecallWork, 100),
            Some("route_explicit_exact")
        );
        assert_eq!(
            workload_label(Metric::RecallWork, 123),
            Some("route_relationship_hybrid")
        );
        assert_eq!(
            workload_label(Metric::RecallRankMicros, 41),
            Some("local_rerank_shadow")
        );
        assert_eq!(
            workload_label(Metric::RecallRankedCandidates, 45),
            Some("local_rerank_timeout")
        );
        assert_eq!(workload_label(Metric::RecallTopCosineMilliscore, 41), None);
        assert_eq!(workload_label(Metric::RecallWork, 99), None);
        assert_eq!(workload_label(Metric::RecallWork, 124), None);
        assert_eq!(workload_label(Metric::RecallOpportunity, 100), None);
    }
    #[test]
    fn every_intent_and_route_resolves_to_its_own_fixed_label() {
        for intent in [
            Intent::Explicit,
            Intent::Identifier,
            Intent::Path,
            Intent::Error,
            Intent::Natural,
            Intent::CrossLanguage,
            Intent::FollowUp,
            Intent::Relationship,
        ] {
            for route in [Route::Exact, Route::Lexical, Route::Hybrid] {
                let expected = format!(
                    "route_{}_{}",
                    intent.as_str().replace('-', "_"),
                    route.as_str()
                );
                let code = routing_workload(intent, route);
                assert_eq!(
                    workload_label(Metric::RecallWork, code),
                    Some(expected.as_str())
                );
            }
        }
    }

    #[test]
    fn local_rerank_outcomes_distinguish_fallbacks_from_faults() {
        for (status, label, outcome) in [
            (LocalRerank::Shadow, "shadow", Outcome::Ok),
            (LocalRerank::Selected, "selected", Outcome::Ok),
            (LocalRerank::PolicyOff, "policy_off", Outcome::Ok),
            (LocalRerank::Cancelled, "cancelled", Outcome::Cancelled),
            (
                LocalRerank::Fallback(Fallback::Timeout),
                "timeout",
                Outcome::Timeout,
            ),
            (
                LocalRerank::Fallback(Fallback::Invalid),
                "invalid",
                Outcome::Failed,
            ),
            (LocalRerank::Fallback(Fallback::Limit), "limit", Outcome::Ok),
            (
                LocalRerank::Fallback(Fallback::NoCompetition),
                "no_competition",
                Outcome::Ok,
            ),
            (
                LocalRerank::Fallback(Fallback::Insufficient),
                "insufficient",
                Outcome::Ok,
            ),
            (LocalRerank::Nested, "nested", Outcome::Ok),
        ] {
            let (code, observed) = status.sample();
            assert_eq!(observed, outcome);
            let expected = format!("local_rerank_{label}");
            for metric in [Metric::RecallRankMicros, Metric::RecallRankedCandidates] {
                assert_eq!(workload_label(metric, code), Some(expected.as_str()));
            }
        }
    }

    #[test]
    fn cosine_offset_preserves_sign_and_rejects_invalid_values() {
        assert_eq!(cosine_milliscore(-1.0), Some(0));
        assert_eq!(cosine_milliscore(0.0), Some(1000));
        assert_eq!(cosine_milliscore(1.0), Some(2000));
        assert_eq!(cosine_milliscore(f32::NAN), None);
        assert_eq!(cosine_milliscore(1.01), None);
    }
}
