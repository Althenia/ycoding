use super::corpus::Query;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const CUTOFF: usize = 5;

#[derive(Default)]
pub struct Tally {
    pub queries: usize,
    pub positives: usize,
    pub recall: f64,
    pub precision_at_1: f64,
    pub precision_at_3: f64,
    pub precision: f64,
    pub reciprocal_rank: f64,
    pub ndcg: f64,
    pub covered: usize,
    pub relevant_covered: usize,
    pub negatives: usize,
    pub abstained: usize,
    pub correct_top_match: usize,
}

pub fn score(tally: &mut Tally, query: &Query, returned: &[String]) {
    tally.queries += 1;
    if query.relevant.is_empty() {
        tally.negatives += 1;
        tally.abstained += usize::from(returned.is_empty());
        return;
    }
    tally.positives += 1;
    if !returned.is_empty() {
        tally.covered += 1;
    }
    let top = &returned[..returned.len().min(CUTOFF)];
    let found = top
        .iter()
        .filter(|id| query.relevant.contains_key(*id))
        .count();
    if found > 0 {
        tally.relevant_covered += 1;
    }
    let found_at = |k: usize| {
        returned
            .iter()
            .take(k)
            .filter(|id| query.relevant.contains_key(*id))
            .count() as f64
            / k as f64
    };
    tally.recall += found as f64 / query.relevant.len() as f64;
    tally.precision_at_1 += found_at(1);
    tally.precision_at_3 += found_at(3);
    tally.precision += found as f64 / CUTOFF as f64;
    tally.reciprocal_rank += returned
        .iter()
        .position(|id| query.relevant.contains_key(id))
        .map_or(0., |i| 1. / (i + 1) as f64);
    let gain =
        |rank: usize, grade: u32| f64::from((1u32 << grade) - 1) / ((rank + 2) as f64).log2();
    let dcg: f64 = top
        .iter()
        .enumerate()
        .map(|(i, id)| gain(i, query.relevant.get(id).copied().unwrap_or(0)))
        .sum();
    let mut ideal: Vec<u32> = query.relevant.values().copied().collect();
    ideal.sort_unstable_by(|a, b| b.cmp(a));
    let best: f64 = ideal
        .iter()
        .take(CUTOFF)
        .enumerate()
        .map(|(i, g)| gain(i, *g))
        .sum();
    tally.ndcg += dcg / best;
    tally.correct_top_match += usize::from(
        returned
            .first()
            .is_some_and(|id| query.relevant.contains_key(id)),
    );
}

impl Tally {
    pub fn json(&self) -> Value {
        let mean = |sum: f64, n: usize| (n != 0).then(|| round(sum / n as f64));
        let rate = |count: usize, n: usize| mean(count as f64, n);
        let false_positives = self.negatives - self.abstained;
        let fired = self.covered + false_positives;
        json!({
            "queries": self.queries,
            "positives": self.positives,
            "recall_at_5": mean(self.recall, self.positives),
            "precision_at_1": mean(self.precision_at_1, self.positives),
            "precision_at_3": mean(self.precision_at_3, self.positives),
            "precision_at_5": mean(self.precision, self.positives),
            "mrr": mean(self.reciprocal_rank, self.positives),
            "ndcg_at_5": mean(self.ndcg, self.positives),
            "retrieval_coverage": rate(self.covered, self.positives),
            "relevant_coverage": rate(self.relevant_covered, self.positives),
            "negatives": self.negatives,
            "negative_false_positives": false_positives,
            "positive_abstentions": self.positives - self.covered,
            "top_match_correct": self.correct_top_match,
            "abstention": [self.abstained, self.negatives],
            "false_positive_rate": rate(false_positives, self.negatives),
            "correct_rejection_rate": rate(self.abstained, self.negatives),
            "positive_abstention_rate": rate(self.positives - self.covered, self.positives),
            "activation_coverage": rate(fired, self.queries),
            "activation_precision": rate(self.correct_top_match, fired),
            "activation_accuracy": rate(self.correct_top_match + self.abstained, self.queries),
            "wilson_95": {
                "precision_at_1": wilson(self.correct_top_match, self.positives),
                "false_positive_rate": wilson(false_positives, self.negatives),
                "positive_abstention_rate": wilson(self.positives - self.covered, self.positives),
            },
        })
    }
}

pub fn wilson(successes: usize, total: usize) -> Option<[f64; 2]> {
    if total == 0 {
        return None;
    }
    let n = total as f64;
    let p = successes as f64 / n;
    let z = 1.959963984540054;
    let correction = z * z / n;
    let center = (p + correction / 2.0) / (1.0 + correction);
    let margin = z * ((p * (1.0 - p) + correction / 4.0) / n).sqrt() / (1.0 + correction);
    Some([
        round((center - margin).max(0.0)),
        round((center + margin).min(1.0)),
    ])
}

fn round(value: f64) -> f64 {
    (value * 10_000.).round() / 10_000.
}

pub fn summarize<'a>(rows: impl Iterator<Item = (&'a Query, &'a Vec<String>)>) -> Value {
    let mut groups: BTreeMap<String, Tally> = BTreeMap::new();
    for (query, returned) in rows {
        let kind = if query.skill { "skill" } else { "concept" };
        let split = if query.holdout {
            "holdout"
        } else {
            "development"
        };
        for key in [
            "all".to_owned(),
            format!("{kind}/all"),
            format!("{kind}/{}", query.category),
            format!("split/{split}"),
            format!("split/{split}/{kind}/all"),
            format!("split/{split}/{kind}/{}", query.category),
        ] {
            score(groups.entry(key).or_default(), query, returned);
        }
    }
    Value::Object(groups.into_iter().map(|(k, v)| (k, v.json())).collect())
}

pub struct Usage {
    pub cpu_ms: u128,
    pub peak_rss_bytes: u64,
    pub cpu_us: u128,
    pub read_blocks: Option<u64>,
    pub written_blocks: Option<u64>,
}

pub fn usage() -> Usage {
    measured_usage().expect("process resource accounting unavailable")
}

#[cfg(unix)]
pub fn measured_usage() -> Option<Usage> {
    let mut raw: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut raw) } != 0 {
        return None;
    }
    let us = |t: libc::timeval| t.tv_sec as u128 * 1_000_000 + t.tv_usec as u128;
    let cpu_us = us(raw.ru_utime) + us(raw.ru_stime);
    let scale = if cfg!(target_os = "macos") { 1 } else { 1024 };
    Some(Usage {
        cpu_us,
        cpu_ms: cpu_us / 1_000,
        peak_rss_bytes: u64::try_from(raw.ru_maxrss).ok()?.checked_mul(scale)?,
        read_blocks: u64::try_from(raw.ru_inblock).ok(),
        written_blocks: u64::try_from(raw.ru_oublock).ok(),
    })
}

#[cfg(not(unix))]
pub fn measured_usage() -> Option<Usage> {
    None
}

pub fn measured_bytes(path: &std::path::Path) -> std::io::Result<u64> {
    let mut bytes = 0u64;
    for entry in std::fs::read_dir(path)? {
        let path = entry?.path();
        let info = std::fs::symlink_metadata(&path)?;
        let size = if info.is_dir() {
            measured_bytes(&path)?
        } else if info.is_file() {
            info.len()
        } else {
            return Err(std::io::ErrorKind::InvalidData.into());
        };
        bytes = bytes
            .checked_add(size)
            .ok_or(std::io::ErrorKind::InvalidData)?;
    }
    Ok(bytes)
}

pub fn directory_bytes(path: &std::path::Path) -> u64 {
    std::fs::read_dir(path).map_or(0, |entries| {
        entries
            .flatten()
            .map(|entry| match entry.metadata() {
                Ok(m) if m.is_dir() => directory_bytes(&entry.path()),
                Ok(m) => m.len(),
                Err(_) => 0,
            })
            .sum()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn labelled_activation_metrics_distinguish_wrong_matches_from_abstention() {
        use super::*;
        let mut query = Query {
            id: "query".into(),
            skill: true,
            category: "fixture".into(),
            text: "query".into(),
            holdout: true,
            relevant: [("match".into(), 1)].into_iter().collect(),
        };
        let mut tally = Tally::default();
        score(&mut tally, &query, &["match".into()]);
        score(&mut tally, &query, &["wrong".into(), "match".into()]);
        score(&mut tally, &query, &[]);
        let positive_only = tally.json();
        assert_eq!(positive_only["false_positive_rate"], Value::Null);
        assert_eq!(positive_only["positive_abstention_rate"], 0.3333);
        query.relevant.clear();
        score(&mut tally, &query, &["wrong".into()]);
        score(&mut tally, &query, &[]);
        let result = tally.json();
        assert_eq!(result["activation_coverage"], 0.6);
        assert_eq!(result["activation_precision"], 0.3333);
        assert_eq!(result["false_positive_rate"], 0.5);
        assert_eq!(result["activation_accuracy"], 0.4);
    }

    #[test]
    fn audit_metrics_precision_uses_five_slots() {
        use super::*;
        let query = Query {
            id: "query".into(),
            skill: false,
            category: "fixture".into(),
            text: "query".into(),
            holdout: false,
            relevant: [("match".into(), 1)].into_iter().collect(),
        };
        let mut tally = Tally::default();
        score(&mut tally, &query, &["match".into()]);
        let result = tally.json();
        assert_eq!(result["precision_at_5"], 0.2);
    }

    #[test]
    fn audit_metrics_mrr_includes_the_complete_returned_list() {
        use super::*;
        let query = Query {
            id: "query".into(),
            skill: false,
            category: "fixture".into(),
            text: "query".into(),
            holdout: false,
            relevant: [("match".into(), 1)].into_iter().collect(),
        };
        let mut returned: Vec<String> = (0..10).map(|i| format!("other-{i}")).collect();
        returned.push("match".into());
        let mut tally = Tally::default();
        score(&mut tally, &query, &returned);
        assert_eq!(tally.json()["mrr"], 0.0909);
    }
}
