use crate::resources::recall::candidate::{Retrieval, Semantic};
use std::time::Instant;
pub(crate) use ycoding_store::analytics::operations::recall::Work;
use ycoding_store::analytics::operations::{self, Metric, Outcome};

#[derive(Clone, Copy)]
pub(crate) enum Route {
    MemoryRanked,
    MemoryAuto,
    Skills,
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
    use super::cosine_milliscore;
    #[test]
    fn cosine_offset_preserves_sign_and_rejects_invalid_values() {
        assert_eq!(cosine_milliscore(-1.0), Some(0));
        assert_eq!(cosine_milliscore(0.0), Some(1000));
        assert_eq!(cosine_milliscore(1.0), Some(2000));
        assert_eq!(cosine_milliscore(f32::NAN), None);
        assert_eq!(cosine_milliscore(1.01), None);
    }
}
