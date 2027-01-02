use super::{DAY, Projection, count, row};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use ycoding_schema::{
    LosslessString,
    feature_value::{MAX_TREND, Point, Row},
    model, provider_request,
    schema::Finite,
    token_usage,
};
use ycoding_store::{Decimal, resources::UsageAnalyticsRequest, usage_cells::Cell};

const LATENCY_LIMIT: usize = 1024;

#[derive(Default)]
struct Spend {
    subtotal: Decimal,
    observed: bool,
    invalid: bool,
}

impl Spend {
    fn add(&mut self, amount: &Decimal) {
        if let Ok(next) = self.subtotal.checked_add(amount) {
            self.subtotal = next;
            self.observed = true;
        } else {
            self.invalid = true;
        }
    }

    fn amount(&self) -> Option<Finite> {
        if !self.observed || self.invalid {
            return None;
        }
        Finite::new(self.subtotal.to_f64().ok()?).ok()
    }
}

#[derive(Default)]
struct Window {
    requests: u64,
    physical: u64,
    failed: u64,
    unknown: u64,
    spend: Spend,
}

impl Window {
    fn add(&mut self, request: &UsageAnalyticsRequest, amount: Option<&Decimal>) {
        self.requests += 1;
        self.physical = self.physical.saturating_add(request.attempts as u64);
        match request.outcome.as_ref().and_then(LosslessString::as_str) {
            Some("failed") => self.failed += 1,
            Some("completed" | "cancelled") => {}
            _ => self.unknown += 1,
        }
        if let Some(amount) = amount {
            self.spend.add(amount);
        }
    }
}

#[derive(Default)]
pub(super) struct Totals {
    all: Window,
    days: BTreeMap<i64, Window>,
    pub(super) legacy: u64,
    dispatched: u64,
    reported: u64,
    priced: u64,
    current_catalog: u64,
    cancelled: u64,
    fallback: u64,
    continued: u64,
    token_totals: Option<[f64; 3]>,
    cache_read: CacheSubtotal,
    cache_write: CacheSubtotal,
    latency: BinaryHeap<Reverse<(i64, u64, i64)>>,
    timed: u64,
    provider: Option<&'static str>,
    mixed_provider: bool,
}

#[derive(Default)]
struct CacheSubtotal {
    tokens: Option<f64>,
    reported: u64,
}

impl CacheSubtotal {
    fn add(&mut self, value: Finite, reported: Option<i64>) {
        let value = value.get();
        if value > 0.0 || (value == 0.0 && reported == Some(1)) {
            *self.tokens.get_or_insert(0.0) += value;
        }
        self.reported += u64::from(reported == Some(1));
    }
}

fn source_feature(source: &LosslessString, agent: &LosslessString) -> Option<&'static str> {
    match source.as_str()? {
        "step" => Some("run.step"),
        "decision" => Some("service.decision"),
        "compaction" => Some("service.compaction"),
        "prediction" => Some("service.prediction"),
        "goal" => Some("goal.synthesis"),
        crate::voice_usage::SOURCE if agent.as_str() == Some(crate::voice_usage::AGENT) => {
            Some("media.voice_costs")
        }
        "prompt" if agent.as_str() == Some("image_gen") => Some("media.image_costs"),
        "prompt" if agent.as_str() == Some("video_gen") => Some("media.video_costs"),
        "prompt" => Some("inference.prompt"),
        "title" => Some("inference.title"),
        "harness-probe" => Some("service.harness_probe"),
        "harness-reflect" => Some("service.harness_reflect"),
        "harness-propose" => Some("service.harness_propose"),
        "harness-compose" => Some("service.harness_compose"),
        _ => None,
    }
}

impl Projection {
    pub(crate) fn corrected(&mut self, cell: &Cell, amount: &Decimal, requests: u64) {
        let source = source_feature(&cell.dimensions.source, &cell.dimensions.agent);
        for id in [Some("service.provider"), source].into_iter().flatten() {
            let Some(totals) = self.requests.get_mut(id) else {
                continue;
            };
            totals.current_catalog = totals.current_catalog.saturating_add(requests);
            totals.all.spend.add(amount);
            if let Some(day) = totals.days.get_mut(&(cell.bucket / DAY * DAY)) {
                day.spend.add(amount);
            }
        }
    }

    pub(crate) fn request(
        &mut self,
        request: &UsageAnalyticsRequest,
        model: &model::Ref,
        timing: Option<&provider_request::Timing>,
    ) {
        if request.attempts < 0 || request.time_created < 0 {
            self.skipped += 1;
            return;
        }
        self.observe(request.time_created);
        let amount = request
            .measurement()
            .and_then(|m| m.known_cost)
            .or(request.cost)
            .filter(|n| *n >= 0.0)
            .and_then(|n| Decimal::from_f64(n).ok());
        let measured = request.measurement().filter(|m| m.version == 2);
        if request.source.as_str() == Some("step")
            && let Some(measurement) = measured
        {
            self.context.add(
                request.time_created,
                request.attempts as u64,
                &measurement.exposures,
            );
        }
        let tokens = (request.attempts > 0)
            .then(|| request.tokens.domain().ok())
            .flatten();
        let reported =
            measured.is_some_and(|m| m.reported_attempts > 0) || request.usage_reported == Some(1);
        let provider = match model.provider_id.0.as_str() {
            Some("anthropic") => Some("anthropic"),
            Some("antigravity") => Some("antigravity"),
            Some("google") => Some("google"),
            Some("grok") => Some("grok"),
            Some("openai") => Some("openai"),
            Some("openrouter") => Some("openrouter"),
            _ => None,
        };
        let source = source_feature(&request.source, &request.agent);
        for id in [Some("service.provider"), source].into_iter().flatten() {
            let totals = self.requests.entry(id).or_default();
            if totals.all.requests == 0 {
                totals.provider = provider;
            }
            totals.mixed_provider |= totals.provider != provider;
            totals.all.add(request, amount.as_ref());
            let day = request.time_created / DAY * DAY;
            totals
                .days
                .entry(day)
                .or_default()
                .add(request, amount.as_ref());
            if totals.days.len() > MAX_TREND {
                totals.days.pop_first();
            }
            totals.dispatched += u64::from(request.attempts > 0);
            totals.cancelled += u64::from(
                request.outcome.as_ref().and_then(LosslessString::as_str) == Some("cancelled"),
            );
            totals.fallback += u64::from(request.continuation.as_str() == Some("fallback"));
            totals.continued += u64::from(request.continuation.as_str() == Some("continued"));
            if let Some(measurement) = measured {
                totals.reported = totals
                    .reported
                    .saturating_add(measurement.reported_attempts as u64);
                totals.priced = totals
                    .priced
                    .saturating_add(measurement.priced_attempts as u64);
            } else {
                totals.legacy += 1;
            }
            if let Some(usage) = &tokens {
                totals
                    .cache_read
                    .add(usage.cache.read, request.cache_read_reported);
                totals
                    .cache_write
                    .add(usage.cache.write, request.cache_write_reported);
                if reported {
                    let sums = totals.token_totals.get_or_insert([0.0; 3]);
                    for (sum, value) in
                        sums.iter_mut()
                            .zip([usage.input, usage.output, usage.reasoning])
                    {
                        *sum += value.get();
                    }
                }
            }
            if self
                .consent_start
                .is_some_and(|start| request.time_created >= start)
                && let Some(total) = timing.and_then(|t| t.total_ms)
            {
                totals.timed += 1;
                totals
                    .latency
                    .push(Reverse((request.time_created, totals.timed, total.get())));
                if totals.latency.len() > LATENCY_LIMIT {
                    totals.latency.pop();
                }
            }
        }
    }
}

impl Totals {
    pub(super) fn partial(&self) -> bool {
        self.all.unknown > 0
            || self.all.spend.invalid
            || (self.legacy < self.all.requests
                && (self.legacy > 0 || self.priced < self.all.physical))
    }

    pub(super) fn finish(self, id: &str, skipped: u64) -> Option<Row> {
        let scope = if id == "service.provider" {
            "All sources, counted once"
        } else {
            "Source subset; already included in provider totals"
        };
        let mut value = row(
            id,
            "observational",
            "logical_request",
            format!(
                "{scope}. Provider settlement, not task success. {} continued, {} legacy, {skipped} unreadable. Reported/priced count v2 attempts at settlement. Current catalog adds estimates for {} requests. Cache reads fully reported on {} requests; writes on {}. Cache subtotals include partial reports. Total latency: latest {} of {} samples.",
                self.continued,
                self.legacy,
                self.current_catalog,
                self.cache_read.reported,
                self.cache_write.reported,
                self.latency.len(),
                self.timed,
            ),
        )?;
        value.observations = count(self.all.requests);
        value.logical = value.observations;
        value.physical = count(self.all.physical);
        if self.all.requests == 0 {
            value.status = if skipped > 0 {
                "unavailable"
            } else {
                "no_observations"
            }
            .into();
            return Some(value);
        }
        if self.legacy == self.all.requests {
            value.status = "legacy".into();
            value.reason = Some("pre_measurement_2".into());
        } else if skipped > 0 || self.partial() {
            value.status = "partial".into();
            value.reason = Some("incomplete_receipts".into());
        } else {
            value.reason = Some("no_verified_task_outcome".into());
        }
        value.provider_id = self
            .provider
            .filter(|_| !self.mixed_provider)
            .map(Into::into);
        value.unknown = count(self.all.unknown);
        value.attempted = count(self.dispatched);
        if self.all.unknown < self.all.requests {
            value.failed = count(self.all.failed);
            value.cancelled = count(self.cancelled);
        }
        value.fallback = count(self.fallback);
        if self.legacy < self.all.requests {
            value.reported = count(self.reported);
            value.priced = count(self.priced);
        }
        value.known_cost = self.all.spend.amount();
        if value.known_cost.is_some() {
            value.cost_basis = Some(
                match (
                    self.legacy > 0,
                    self.priced == self.all.physical,
                    self.current_catalog > 0,
                ) {
                    (_, _, true) => "recorded_and_current_catalog_subtotal",
                    (true, _, _) => "recorded_legacy_subtotal",
                    (false, true, _) => "catalog_estimate",
                    (false, false, _) => "catalog_estimate_incomplete",
                }
                .into(),
            );
        }
        value.cache_read_tokens = self.cache_read.tokens.map(Finite::new).transpose().ok()?;
        value.cache_write_tokens = self.cache_write.tokens.map(Finite::new).transpose().ok()?;
        if let Some([input, output, reasoning]) = self.token_totals {
            value.tokens = Some(token_usage::Info {
                input: Finite::new(input).ok()?,
                output: Finite::new(output).ok()?,
                reasoning: Finite::new(reasoning).ok()?,
                cache: token_usage::Cache {
                    read: value.cache_read_tokens.unwrap_or(Finite::new(0.0).ok()?),
                    write: value.cache_write_tokens.unwrap_or(Finite::new(0.0).ok()?),
                },
            });
        }
        if !self.latency.is_empty() {
            let mut times = self
                .latency
                .into_iter()
                .map(|Reverse((_, _, ms))| ms)
                .collect::<Vec<_>>();
            times.sort_unstable();
            let percentile = |percent: usize, minimum| {
                if times.len() < minimum {
                    return None;
                }
                count(times[(times.len() * percent).div_ceil(100) - 1] as u64)
            };
            value.latency_samples = count(times.len() as u64);
            value.p50_ms = percentile(50, 5);
            value.p95_ms = percentile(95, 20);
            value.p99_ms = percentile(99, 100);
        }
        value.trend = Some(
            self.days
                .into_iter()
                .map(|(day, window)| {
                    Some(Point {
                        from: count(day as u64)?,
                        observations: count(window.requests)?,
                        failed: (window.unknown < window.requests)
                            .then(|| count(window.failed))
                            .flatten(),
                        physical: count(window.physical),
                        known_cost: window.spend.amount(),
                    })
                })
                .collect::<Option<Vec<_>>>()?,
        );
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::source_feature;

    #[test]
    fn media_subsets_never_charge_the_prompt_feature() {
        for (source, agent, expected) in [
            ("prompt", "image_gen", "media.image_costs"),
            ("prompt", "video_gen", "media.video_costs"),
            ("prompt", "voice", "media.voice_costs"),
            ("prompt", "image_gen_helper", "inference.prompt"),
            ("prompt", "", "inference.prompt"),
            ("step", "image_gen", "run.step"),
            ("step", "video_gen", "run.step"),
        ] {
            assert_eq!(
                source_feature(&source.into(), &agent.into()),
                Some(expected)
            );
        }
        assert_eq!(source_feature(&"".into(), &"video_gen".into()), None);
    }
}
