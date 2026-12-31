use ycoding_ai::llm;
use ycoding_schema::{DomainDecode, JsonValue, ObjectEncoder, model, token_usage};

pub(crate) fn valid_counter(value: Option<f64>) -> bool {
    value.is_some_and(|value| value.is_finite() && value >= 0.0)
}

#[derive(Clone, Copy)]
pub(crate) struct AttemptUsage {
    pub(crate) counts: [f64; 5],
    pub(crate) cost: Option<f64>,
    pub(crate) known_cost: Option<f64>,
    pub(crate) priced_attempts: u32,
    pub(crate) reported_attempts: u32,
    cost_complete: bool,
    pub(crate) usage_reported: bool,
    pub(crate) read_reported: bool,
    pub(crate) write_reported: bool,
}
impl Default for AttemptUsage {
    fn default() -> Self {
        Self {
            counts: [0.0; 5],
            cost: None,
            known_cost: None,
            priced_attempts: 0,
            reported_attempts: 0,
            cost_complete: true,
            usage_reported: true,
            read_reported: true,
            write_reported: true,
        }
    }
}
impl AttemptUsage {
    pub(crate) fn missing() -> Self {
        Self {
            cost_complete: false,
            usage_reported: false,
            read_reported: false,
            write_reported: false,
            ..Self::default()
        }
    }

    pub(crate) fn reported(
        report: &llm::Usage,
        costs: &[ycoding_schema::model::Cost],
        route_id: &str,
        context_used: Option<f64>,
    ) -> Self {
        let tokens = tokens(Some(report));
        let normalized = ycoding_schema::token_usage::Info::decode(&tokens)
            .expect("normalized usage encodes tokens");
        let counts = [
            normalized.input.get(),
            normalized.output.get(),
            normalized.reasoning.get(),
            normalized.cache.read.get(),
            normalized.cache.write.get(),
        ];
        let cost = estimated_cost_from_llm(costs, report, &tokens, route_id, context_used);
        let usage_reported = complete(report, route_id);
        Self {
            counts,
            cost,
            known_cost: cost,
            priced_attempts: u32::from(cost.is_some()),
            reported_attempts: u32::from(usage_reported),
            cost_complete: cost.is_some(),
            usage_reported,
            read_reported: valid_counter(report.cache_read_input_tokens),
            write_reported: valid_counter(report.cache_write_input_tokens),
        }
    }
    pub(crate) fn add(self, next: Self) -> Self {
        let cost_complete = self.cost_complete && next.cost_complete;
        let known_cost = match (self.known_cost, next.known_cost) {
            (Some(left), Some(right)) => Some(left + right),
            (left, right) => left.or(right),
        };
        Self {
            counts: std::array::from_fn(|index| self.counts[index] + next.counts[index]),
            cost: cost_complete.then_some(known_cost).flatten(),
            known_cost,
            priced_attempts: self.priced_attempts.saturating_add(next.priced_attempts),
            reported_attempts: self
                .reported_attempts
                .saturating_add(next.reported_attempts),
            cost_complete,
            usage_reported: self.usage_reported && next.usage_reported,
            read_reported: self.read_reported && next.read_reported,
            write_reported: self.write_reported && next.write_reported,
        }
    }
    pub(crate) fn observe(
        &mut self,
        finish: &llm::Finish,
        costs: &[model::Cost],
        request: &llm::Request,
        now: i64,
    ) {
        let attempt = finish.usage.as_ref().map_or_else(Self::missing, |report| {
            Self::reported(
                report,
                &served_costs(costs, request, Some(finish), now),
                &request.model.route.id,
                None,
            )
        });
        *self = self.add(attempt);
    }
    pub(crate) fn tokens(self) -> JsonValue {
        let [input, output, reasoning, read, write] = self.counts;
        ObjectEncoder::new()
            .field("input", &input)
            .field("output", &output)
            .field("reasoning", &reasoning)
            .field(
                "cache",
                &ObjectEncoder::new()
                    .field("read", &read)
                    .field("write", &write)
                    .finish(),
            )
            .finish()
    }
    pub(crate) fn fields(self, encoder: ObjectEncoder) -> ObjectEncoder {
        encoder
            .field("cost", &self.cost.unwrap_or_default())
            .optional("costReported", &self.cost.is_none().then_some(false))
            .field("tokens", &self.tokens())
    }
}

pub fn tokens(usage: Option<&llm::Usage>) -> JsonValue {
    ObjectEncoder::new()
        .field(
            "input",
            &safe(usage.and_then(|usage| usage.non_cached_input_tokens)),
        )
        .field(
            "output",
            &usage.map_or(0.0, llm::Usage::visible_output_tokens),
        )
        .field(
            "reasoning",
            &safe(usage.and_then(|usage| usage.reasoning_tokens)),
        )
        .field(
            "cache",
            &ObjectEncoder::new()
                .field(
                    "read",
                    &safe(usage.and_then(|usage| usage.cache_read_input_tokens)),
                )
                .field(
                    "write",
                    &safe(usage.and_then(|usage| usage.cache_write_input_tokens)),
                )
                .finish(),
        )
        .finish()
}

pub fn timing(usage: Option<&llm::Usage>) -> Option<JsonValue> {
    let duration = |value: Option<f64>| {
        value.filter(|value| {
            value.is_finite()
                && *value >= 0.0
                && value.fract() == 0.0
                && *value <= 9007199254740991.0
        })
    };
    let timing = ObjectEncoder::new()
        .optional(
            "promptEvalDurationNs",
            &duration(usage.and_then(|usage| usage.prompt_eval_duration_ns)),
        )
        .optional(
            "generationDurationNs",
            &duration(usage.and_then(|usage| usage.generation_duration_ns)),
        )
        .optional(
            "loadDurationNs",
            &duration(usage.and_then(|usage| usage.load_duration_ns)),
        )
        .finish();
    matches!(&timing, JsonValue::Object(fields) if fields.iter().next().is_some()).then_some(timing)
}

#[derive(Default)]
pub struct GenerationTimes {
    pub started: Option<u64>,
    pub text: Option<u64>,
    pub reasoning: Option<u64>,
    pub tool_input: Option<u64>,
    pub ended: Option<u64>,
    pub streamed_output_units: u64,
}

const MAX_SAFE: u64 = 9_007_199_254_740_991;

pub fn generation_timing(usage: Option<&llm::Usage>, times: &GenerationTimes) -> Option<JsonValue> {
    let generated = safe(usage.map(llm::Usage::visible_output_tokens))
        + safe(usage.and_then(|usage| usage.reasoning_tokens));
    let generated = (generated.fract() == 0.0 && generated > 0.0 && generated <= MAX_SAFE as f64)
        .then_some(generated);
    let measured = generated.map(|tokens| ObjectEncoder::new().field("generatedTokens", &tokens));
    let duration = [times.text, times.reasoning, times.tool_input]
        .into_iter()
        .flatten()
        .min()
        .or(times.started)
        .zip(times.ended)
        .and_then(|(start, ended)| ended.checked_sub(start))
        .filter(|duration| *duration <= MAX_SAFE)
        .map(|duration| duration.max(1) as f64);
    let Some(duration) = duration else {
        return measured.map(ObjectEncoder::finish);
    };
    if let Some(measured) = measured {
        return Some(
            measured
                .field("observedGenerationDurationNs", &duration)
                .finish(),
        );
    }
    (times.streamed_output_units > 0).then(|| {
        ObjectEncoder::new()
            .field(
                "estimatedTokens",
                &((times.streamed_output_units.saturating_add(2) / 4).max(1) as f64),
            )
            .field("estimatedGenerationDurationNs", &duration)
            .finish()
    })
}

pub fn one_hour_cache_writes(usage: Option<&llm::Usage>) -> Option<f64> {
    let usage = usage?;
    let JsonValue::Object(metadata) = usage.provider_metadata.as_ref()? else {
        return None;
    };
    let JsonValue::Object(anthropic) = metadata.get(&"anthropic".into())? else {
        return None;
    };
    let JsonValue::Object(creation) = anthropic.get(&"cache_creation".into())? else {
        return None;
    };
    let JsonValue::Number(count) = creation.get(&"ephemeral_1h_input_tokens".into())? else {
        return None;
    };
    (count.is_finite() && *count >= 0.0 && *count <= safe(usage.cache_write_input_tokens))
        .then_some(*count)
}

pub fn cost(costs: &[model::Cost], tokens: &JsonValue, one_hour_writes: Option<f64>) -> f64 {
    estimated_cost(costs, tokens, one_hour_writes).unwrap_or(0.0)
}

pub fn estimated_cost(
    costs: &[model::Cost],
    tokens: &JsonValue,
    one_hour_writes: Option<f64>,
) -> Option<f64> {
    let usage = token_usage::Info::decode(tokens).expect("normalized tokens encode usage");
    let context = usage.input.get() + usage.cache.read.get() + usage.cache.write.get();
    estimated_cost_with_context(costs, tokens, one_hour_writes, Some(context))
}

pub fn estimated_cost_with_context(
    costs: &[model::Cost],
    tokens: &JsonValue,
    one_hour_writes: Option<f64>,
    tier_context: Option<f64>,
) -> Option<f64> {
    let usage = token_usage::Info::decode(tokens).expect("normalized tokens encode usage");
    let cost = select_cost_tier(costs, tier_context);
    cost.map(|cost| {
        let cache_write = match one_hour_writes.filter(|count| *count <= usage.cache.write.get()) {
            Some(one_hour) => {
                2.0 * one_hour * cost.input.get()
                    + (usage.cache.write.get() - one_hour) * cost.cache.write.get()
            }
            None => usage.cache.write.get() * cost.cache.write.get(),
        };
        (usage.input.get() * cost.input.get()
            + (usage.output.get() + usage.reasoning.get()) * cost.output.get()
            + usage.cache.read.get() * cost.cache.read.get()
            + cache_write)
            / 1_000_000.0
    })
}

pub(crate) fn reported(usage: Option<&llm::Usage>) -> bool {
    usage.is_some_and(|usage| {
        [usage.non_cached_input_tokens, usage.output_tokens]
            .into_iter()
            .all(valid_counter)
    })
}

fn complete(report: &llm::Usage, route_id: &str) -> bool {
    reported(Some(report))
        && (!matches!(route_id, "openai-chat" | "openai-compatible-chat")
            || valid_counter(report.input_tokens))
}

pub fn estimated_cost_from_llm(
    costs: &[model::Cost],
    report: &llm::Usage,
    tokens: &JsonValue,
    route_id: &str,
    context_used: Option<f64>,
) -> Option<f64> {
    if costs.is_empty() || !complete(report, route_id) {
        return None;
    }
    let tier_context = if super::cache_diagnostics::subscription_context(route_id) {
        context_used.filter(|value| value.is_finite() && *value >= 0.0)
    } else {
        let usage = token_usage::Info::decode(tokens).expect("normalized tokens encode usage");
        Some(usage.input.get() + usage.cache.read.get() + usage.cache.write.get())
    };
    estimated_cost_with_context(
        costs,
        tokens,
        one_hour_cache_writes(Some(report)),
        tier_context,
    )
}

fn select_cost_tier(costs: &[model::Cost], tier_context: Option<f64>) -> Option<&model::Cost> {
    match tier_context {
        Some(context) => costs
            .iter()
            .filter(|cost| {
                cost.tier
                    .as_ref()
                    .is_some_and(|tier| context > tier.size.get() as f64)
            })
            .min_by_key(|cost| {
                std::cmp::Reverse(cost.tier.as_ref().expect("tier exists").size.get())
            })
            .or_else(|| costs.iter().find(|cost| cost.tier.is_none())),
        None => costs.iter().find(|cost| cost.tier.is_none()),
    }
}

fn safe(value: Option<f64>) -> f64 {
    value
        .filter(|value| value.is_finite() && *value >= 0.0)
        .unwrap_or(0.0)
}

pub(crate) fn apply(
    tx: &mut ycoding_store::Write<'_>,
    object: &ycoding_schema::ObjectDecoder<'_>,
    id: &ycoding_schema::LosslessString,
) -> Result<(), ycoding_store::Error> {
    use ycoding_store::session::SessionTable;
    let cost: ycoding_schema::money::Usd = object
        .field("cost")
        .map_err(super::projector::record_error)?;
    let tokens: token_usage::Info = object
        .field("tokens")
        .map_err(super::projector::record_error)?;
    let key = super::key(id);
    let Some(mut row) = tx.get::<SessionTable>(&key)? else {
        return Err(ycoding_store::Error::Rejected("Session not found"));
    };
    let add = |current: i64, value: f64| {
        if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > i64::MAX as f64 {
            return Err(ycoding_store::Error::Rejected("Invalid token usage"));
        }
        current
            .checked_add(value as i64)
            .ok_or(ycoding_store::Error::Rejected("Token usage overflow"))
    };
    row.cost += cost.get();
    row.tokens_input = add(row.tokens_input, tokens.input.get())?;
    row.tokens_output = add(row.tokens_output, tokens.output.get())?;
    row.tokens_reasoning = add(row.tokens_reasoning, tokens.reasoning.get())?;
    row.tokens_cache_read = add(row.tokens_cache_read, tokens.cache.read.get())?;
    row.tokens_cache_write = add(row.tokens_cache_write, tokens.cache.write.get())?;
    SessionTable::put(tx, &row)
}

#[cfg(test)]
mod tests {
    use super::{estimated_cost_from_llm, tokens};
    use ycoding_ai::llm;
    use ycoding_schema::{DomainDecode, model, parse_json};

    fn tiered_costs() -> Vec<model::Cost> {
        vec![
            model::Cost::decode(
                &parse_json(r#"{"input":2,"output":6,"cache":{"read":0.5,"write":2.5}}"#).unwrap(),
            )
            .unwrap(),
            model::Cost::decode(
                &parse_json(
                    r#"{"tier":{"type":"context","size":200000},"input":4,"output":12,"cache":{"read":1,"write":5}}"#,
                )
                .unwrap(),
            )
            .unwrap(),
        ]
    }

    #[test]
    fn multi_turn_routes_evaluate_pricing_tier_from_context_used_or_base_tier() {
        let costs = tiered_costs();
        let report = llm::Usage {
            non_cached_input_tokens: Some(300_000.0),
            output_tokens: Some(1_000.0),
            ..Default::default()
        };
        let encoded = tokens(Some(&report));
        for route in ["antigravity-acp", "claude-agent"] {
            let low_context =
                estimated_cost_from_llm(&costs, &report, &encoded, route, Some(50_000.0))
                    .expect("base tier cost");
            let missing_context = estimated_cost_from_llm(&costs, &report, &encoded, route, None)
                .expect("base tier cost when unsampled");
            let high_context =
                estimated_cost_from_llm(&costs, &report, &encoded, route, Some(250_000.0))
                    .expect("long-context tier cost");
            let expected_base = (300_000.0 * 2.0 + 1_000.0 * 6.0) / 1_000_000.0;
            let expected_high = (300_000.0 * 4.0 + 1_000.0 * 12.0) / 1_000_000.0;
            assert!((low_context - expected_base).abs() < 1e-12, "{route}");
            assert!((missing_context - expected_base).abs() < 1e-12, "{route}");
            assert!((high_context - expected_high).abs() < 1e-12, "{route}");
        }
    }

    #[test]
    fn missing_billable_tokens_return_none_even_on_free_models() {
        let costs = tiered_costs();
        let missing_input = llm::Usage {
            non_cached_input_tokens: None,
            output_tokens: Some(100.0),
            ..Default::default()
        };
        assert_eq!(
            estimated_cost_from_llm(
                &costs,
                &missing_input,
                &tokens(Some(&missing_input)),
                "openai-responses",
                None
            ),
            None
        );
        let missing_output = llm::Usage {
            non_cached_input_tokens: Some(100.0),
            output_tokens: None,
            ..Default::default()
        };
        assert_eq!(
            estimated_cost_from_llm(
                &costs,
                &missing_output,
                &tokens(Some(&missing_output)),
                "openai-responses",
                None
            ),
            None
        );
        let free = vec![
            model::Cost::decode(
                &parse_json(r#"{"input":0,"output":0,"cache":{"read":0,"write":0}}"#).unwrap(),
            )
            .unwrap(),
        ];
        assert_eq!(
            estimated_cost_from_llm(
                &free,
                &missing_input,
                &tokens(Some(&missing_input)),
                "antigravity-interactions",
                None
            ),
            None
        );
        let zero = llm::Usage {
            non_cached_input_tokens: Some(0.0),
            output_tokens: Some(0.0),
            ..Default::default()
        };
        assert_eq!(
            estimated_cost_from_llm(
                &free,
                &zero,
                &tokens(Some(&zero)),
                "antigravity-interactions",
                None
            ),
            Some(0.0)
        );
    }
}

pub(super) fn requested_retention(request: &llm::Request) -> Option<f64> {
    match request.model.route.id.as_str() {
        "openai-responses" | "openai-responses-websocket" | "openai-chat" => {
            let JsonValue::Object(options) = ycoding_ai::openai_options::cache_options(request)?
            else {
                return None;
            };
            match options.get(&"ttl".into())? {
                JsonValue::String(ttl) if ttl.as_str() == Some("12h") => Some(43_200.0),
                JsonValue::String(ttl) if ttl.as_str() == Some("30m") => Some(1_800.0),
                _ => None,
            }
        }
        "anthropic-messages" => match request.cache {
            ycoding_ai::cache::Policy::Explicit { ttl_seconds, .. } => ttl_seconds,
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn gemini_write_schedule(model: &str, at: i64) -> bool {
    model.starts_with("gemini-4-")
        && chrono::DateTime::from_timestamp_millis(at).is_some_and(|time| {
            time.date_naive()
                >= chrono::NaiveDate::from_ymd_opt(2027, 1, 12).expect("valid calendar date")
        })
}

pub(crate) fn served_costs<'a>(
    catalog: &'a [model::Cost],
    request: &llm::Request,
    finish: Option<&llm::Finish>,
    at: i64,
) -> std::borrow::Cow<'a, [model::Cost]> {
    use std::borrow::Cow;
    use ycoding_schema::{money::UsdPerMillionTokens, schema::Int};
    let route = &request.model.route;
    let model = request.model.id.as_str().unwrap_or_default();
    let Some(finish) = finish else {
        return Cow::Borrowed(catalog);
    };
    if route.id == "gemini"
        && request.model.provider.0.as_str() == Some("google")
        && route.endpoint.base_url.trim_end_matches('/') == ycoding_ai::gemini::DEFAULT_BASE_URL
        && model.starts_with("gemini-4-")
    {
        let http = route
            .defaults
            .http
            .overlay(&request.model.defaults.http)
            .overlay(&request.http);
        let excluded = match &http.body {
            Some(JsonValue::Object(body)) => {
                let batch = matches!(body.get(&"serviceTier".into()), Some(JsonValue::String(tier)) if tier.as_str().is_some_and(|s| s.eq_ignore_ascii_case("batch")));
                let disabled = matches!(body.get(&"cacheControl".into()), Some(JsonValue::Object(control)) if control.get(&"mode".into()) == Some(&JsonValue::String("OFF".into())));
                batch || disabled
            }
            _ => false,
        };
        let paid = gemini_write_schedule(model, at) && !excluded;
        if paid
            && finish.usage.as_ref().is_some_and(|u| {
                u.cache_write_input_tokens.is_none()
                    && u.non_cached_input_tokens.is_some_and(|n| n > 0.0)
            })
        {
            return Cow::Borrowed(&[]);
        }
        let mut rates = catalog.to_vec();
        for rate in &mut rates {
            let Ok(write) =
                UsdPerMillionTokens::new(rate.input.get() * if paid { 1.25 } else { 1.0 })
            else {
                return Cow::Borrowed(&[]);
            };
            rate.cache.read =
                UsdPerMillionTokens::new(rate.input.get() * 0.05).expect("discounted input price");
            rate.cache.write = write;
        }
        return Cow::Owned(rates);
    }
    if !matches!(
        route.id.as_str(),
        "openai-responses" | "openai-responses-websocket"
    ) || request.model.provider.0.as_str() != Some("openai")
        || !ycoding_ai::cache::is_public_openai_responses_endpoint(&route.endpoint.base_url)
    {
        return Cow::Borrowed(catalog);
    }
    let base = model.strip_suffix("-fast").unwrap_or(model);
    let standard = match base {
        "gpt-6.2-sol" => 2.0,
        "gpt-6.2-astra" | "gpt-6.3-astra" => 8.0,
        _ => return Cow::Borrowed(catalog),
    };
    let Some(JsonValue::Object(meta)) = &finish.provider_metadata else {
        return Cow::Borrowed(catalog);
    };
    let Some(JsonValue::Object(openai)) = meta.get(&"openai".into()) else {
        return Cow::Borrowed(catalog);
    };
    let Some(JsonValue::String(tier)) = openai.get(&"serviceTier".into()) else {
        return Cow::Borrowed(catalog);
    };
    let multiplier = match tier.as_str() {
        Some("default" | "standard") => 1.0,
        Some("priority" | "fast") => 2.0,
        Some("ultrafast") if base != "gpt-6.3-astra" => {
            if at < 1_803_888_000_000 {
                3.0
            } else {
                6.0
            }
        }
        _ => return Cow::Borrowed(&[]),
    };
    let write = if requested_retention(request) == Some(43_200.0) {
        2.5
    } else {
        1.25
    };
    let price = |n| UsdPerMillionTokens::new(n).expect("fixed token price");
    let input = standard * multiplier;
    Cow::Owned(
        [false, true]
            .map(|long| {
                let rate = if long { input * 2.0 } else { input };
                model::Cost {
                    tier: long.then(|| model::Tier {
                        size: Int::new(272_000).expect("context threshold"),
                    }),
                    input: price(rate),
                    output: price(input * if long { 7.5 } else { 5.0 }),
                    cache: model::CacheCost {
                        read: price(rate * 0.05),
                        write: price(rate * write),
                    },
                }
            })
            .to_vec(),
    )
}

#[cfg(test)]
mod served_prices {
    use super::*;
    use ycoding_ai::route::Route;
    use ycoding_schema::parse_json;

    fn estimate(
        request: llm::Request,
        tier: &str,
        at: i64,
        input: f64,
        write: Option<f64>,
    ) -> Option<f64> {
        let finish = llm::Finish {
            reason: llm::FinishReason::Stop,
            usage: Some(llm::Usage {
                non_cached_input_tokens: Some(input),
                output_tokens: Some(0.0),
                cache_write_input_tokens: write,
                ..Default::default()
            }),
            provider_metadata: Some(
                parse_json(&format!(r#"{{"openai":{{"serviceTier":"{tier}"}}}}"#)).unwrap(),
            ),
        };
        let catalog = [model::Cost::decode(
            &parse_json(r#"{"input":8,"output":40,"cache":{"read":0.4,"write":0}}"#).unwrap(),
        )
        .unwrap()];
        let report = finish.usage.as_ref().unwrap();
        let costs = served_costs(&catalog, &request, Some(&finish), at);
        estimated_cost_from_llm(
            &costs,
            report,
            &tokens(Some(report)),
            &request.model.route.id,
            None,
        )
    }

    #[test]
    fn direct_openai_cost_uses_served_tier_and_context_band() {
        let request = llm::Request::new(Route::openai_responses().model("gpt-6.2-astra"));
        for (tier, at, input, expected) in [
            ("default", 0, 272000.0, 2.176),
            ("priority", 0, 272000.0, 4.352),
            ("fast", 0, 300000.0, 9.6),
            ("ultrafast", 1803887999999, 100000.0, 2.4),
            ("ultrafast", 1803888000000, 100000.0, 4.8),
        ] {
            assert_eq!(
                estimate(request.clone(), tier, at, input, None),
                Some(expected)
            );
        }
        assert_eq!(estimate(request, "unknown", 0, 100.0, None), None);
    }

    #[test]
    fn gemini_four_prices_only_reported_cache_writes_from_the_effective_date() {
        let route = ycoding_ai::google::route(Default::default());
        let request = llm::Request::new(route.model("gemini-4-neon"));
        assert_eq!(
            estimate(request.clone(), "", 1_799_668_800_000, 0.0, Some(100000.0)),
            Some(0.8)
        );
        assert_eq!(
            estimate(request.clone(), "", 1_799_755_200_000, 0.0, Some(100000.0)),
            Some(1.0)
        );
        assert_eq!(estimate(request, "", 1_799_755_200_000, 100.0, None), None);
        assert_eq!(
            estimate(
                llm::Request::new(route.model("gemini-3.8-flash")),
                "",
                1_799_755_200_000,
                100000.0,
                None
            ),
            Some(0.8)
        );
    }
    #[test]
    fn gemini_opt_out_keeps_reads_and_batch_and_subscriptions_do_not_pay_online_writes() {
        let route = ycoding_ai::google::route(Default::default());
        let mut request = llm::Request::new(route.model("gemini-4-neon"));
        let at = 1_799_755_200_000;
        request.http.body = Some(parse_json(r#"{"cacheControl":{"mode":"OFF"}}"#).unwrap());
        let finish = llm::Finish {
            reason: llm::FinishReason::Stop,
            provider_metadata: None,
            usage: Some(llm::Usage {
                non_cached_input_tokens: Some(100000.0),
                cache_read_input_tokens: Some(100000.0),
                output_tokens: Some(0.0),
                ..Default::default()
            }),
        };
        let catalog = [model::Cost::decode(
            &parse_json(r#"{"input":4,"output":20,"cache":{"read":0,"write":0}}"#).unwrap(),
        )
        .unwrap()];
        let prices = served_costs(&catalog, &request, Some(&finish), at);
        assert_eq!(
            estimated_cost(&prices, &tokens(finish.usage.as_ref()), None),
            Some(0.42)
        );
        request.http.body = Some(parse_json(r#"{"serviceTier":"batch"}"#).unwrap());
        assert_eq!(
            estimate(request.clone(), "", at, 0.0, Some(100000.0)),
            Some(0.8)
        );
        request.http.body = None;
        request.model.provider.0 = "antigravity".into();
        assert!(
            matches!(served_costs(&catalog, &request, Some(&finish), at), std::borrow::Cow::Borrowed(rates) if rates == catalog)
        );
    }
}
