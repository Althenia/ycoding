use ycoding_ai::llm;
use ycoding_schema::{DomainDecode, JsonValue, ObjectEncoder, model, token_usage};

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
            .all(|value| value.is_some_and(|value| value.is_finite() && value >= 0.0))
    })
}

pub fn estimated_cost_from_llm(
    costs: &[model::Cost],
    report: &llm::Usage,
    tokens: &JsonValue,
    route_id: &str,
    context_used: Option<f64>,
) -> Option<f64> {
    if costs.is_empty() || !reported(Some(report)) {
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
