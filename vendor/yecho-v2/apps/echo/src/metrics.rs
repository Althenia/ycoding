use crate::text::has_disallowed_control;
use std::collections::{BTreeMap, VecDeque};

const MAX_LATENCY_STAGES: usize = 32;
const MAX_COUNTER_STAGES: usize = 32;
pub(crate) const MAX_SAMPLES_PER_STAGE: usize = 256;
const MAX_STAGE_BYTES: usize = 64;
pub(crate) const MIN_P50_SAMPLES: usize = 2;
pub(crate) const MIN_P95_SAMPLES: usize = 20;
pub(crate) const MIN_P99_SAMPLES: usize = 100;

fn is_valid_stage(stage: &str) -> bool {
    !stage.trim().is_empty()
        && stage.len() <= MAX_STAGE_BYTES
        && !has_disallowed_control(stage, false)
}

#[derive(Clone, Debug)]
struct StageWindow {
    samples: VecDeque<u64>,
    count: u64,
}

impl StageWindow {
    fn new() -> Self {
        Self {
            samples: VecDeque::with_capacity(MAX_SAMPLES_PER_STAGE),
            count: 0,
        }
    }

    fn push(&mut self, ms: u64) {
        if self.samples.len() >= MAX_SAMPLES_PER_STAGE {
            self.samples.pop_front();
        }
        self.samples.push_back(ms);
        self.count = self.count.saturating_add(1);
    }
}

#[derive(Clone, Debug, Default)]
pub struct LatencyMetrics {
    stages: BTreeMap<&'static str, StageWindow>,
}

impl LatencyMetrics {
    pub fn record(&mut self, stage: &'static str, ms: u64) {
        if !is_valid_stage(stage) {
            return;
        }
        if !self.stages.contains_key(stage) && self.stages.len() >= MAX_LATENCY_STAGES {
            return;
        }
        self.stages
            .entry(stage)
            .or_insert_with(StageWindow::new)
            .push(ms);
    }

    pub fn diagnostics(&self) -> Vec<String> {
        let mut lines = Vec::with_capacity(self.stages.len());
        for (&stage, window) in &self.stages {
            if window.samples.is_empty() {
                continue;
            }
            let mut sorted: Vec<u64> = window.samples.iter().copied().collect();
            sorted.sort_unstable();
            let n = sorted.len();
            let max = sorted[n - 1];
            let line = if n >= MIN_P99_SAMPLES {
                let p50 = percentile(&sorted, 50);
                let p95 = percentile(&sorted, 95);
                let p99 = percentile(&sorted, 99);
                format!(
                    "{stage}: count={} window={n} p50={p50}ms p95={p95}ms p99={p99}ms max={max}ms",
                    window.count
                )
            } else if n >= MIN_P95_SAMPLES {
                let p50 = percentile(&sorted, 50);
                let p95 = percentile(&sorted, 95);
                format!(
                    "{stage}: count={} window={n} p50={p50}ms p95={p95}ms max={max}ms",
                    window.count
                )
            } else if n >= MIN_P50_SAMPLES {
                let p50 = percentile(&sorted, 50);
                format!(
                    "{stage}: count={} window={n} p50={p50}ms max={max}ms",
                    window.count
                )
            } else {
                format!("{stage}: count={} window={n} max={max}ms", window.count)
            };
            lines.push(line);
        }
        lines
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EventCounters {
    counts: BTreeMap<&'static str, u64>,
}

impl EventCounters {
    pub fn record(&mut self, stage: &'static str, amount: u64) {
        if amount == 0 || !is_valid_stage(stage) {
            return;
        }
        if !self.counts.contains_key(stage) && self.counts.len() >= MAX_COUNTER_STAGES {
            return;
        }
        let entry = self.counts.entry(stage).or_insert(0);
        *entry = entry.saturating_add(amount);
    }

    pub fn diagnostics(&self) -> Vec<String> {
        self.counts
            .iter()
            .map(|(&stage, &count)| format!("{stage}: count={count}"))
            .collect()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Metrics {
    latencies: LatencyMetrics,
    counters: EventCounters,
}

impl Metrics {
    pub fn record(&mut self, stage: &'static str, ms: u64) {
        self.latencies.record(stage, ms);
    }

    pub fn record_count(&mut self, stage: &'static str, amount: u64) {
        self.counters.record(stage, amount);
    }

    pub fn diagnostics(&self) -> Vec<String> {
        let mut lines = self.latencies.diagnostics();
        lines.extend(self.counters.diagnostics());
        lines
    }
}

pub(crate) fn percentile(sorted: &[u64], p: usize) -> u64 {
    let n = sorted.len();
    let rank = n.saturating_mul(p).saturating_add(99) / 100;
    let index = rank.saturating_sub(1).min(n - 1);
    sorted[index]
}

pub fn audio_estimate(model: &str, output_ms: u32, elapsed_ms: u32, year: i32) -> Option<f64> {
    let seconds = f64::from(output_ms) / 1000.;
    let standard = if year >= 2027 { 2. } else { 1. };
    let cost = match model {
        "gemini-3.8-flash-tts" => seconds / 10. * 0.00225 * standard,
        "gemini-3.8-flash-lite-tts" => seconds / 10. * 0.0015 * standard,
        "gemini-live-1" | "gemini-4-live" => seconds / 60. * 0.018,
        "gemini-4-live-translate" => seconds / 60. * 0.0315,
        "gpt-realtime-2.1-mini" => seconds * 0.0004,
        "gpt-live-1.1" | "gpt-live-1.2" => f64::from(elapsed_ms) / 60000. * 0.05,
        _ => return None,
    };
    Some(cost)
}
