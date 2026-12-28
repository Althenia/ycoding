use ycoding_ai::llm;
use ycoding_schema::{
    JsonValue, ObjectEncoder, model, provider_request, schema::PositiveInt,
    session_cache_diagnostics,
};

pub struct Reported {
    pub mechanism: &'static str,
    pub read: bool,
    pub write: bool,
}

pub fn reported(route_id: &str, provider_id: &str, usage: Option<&llm::Usage>) -> Reported {
    let read = usage.and_then(|usage| usage.cache_read_input_tokens);
    let write = usage.and_then(|usage| usage.cache_write_input_tokens);
    Reported {
        mechanism: mechanism(route_id, provider_id, read.is_some() || write.is_some()),
        read: super::usage::valid_counter(read),
        write: super::usage::valid_counter(write),
    }
}

pub fn provider_cache(route_id: &str, provider_id: &str, usage: Option<&llm::Usage>) -> JsonValue {
    let reported = reported(route_id, provider_id, usage);
    ObjectEncoder::new()
        .field("mechanism", reported.mechanism)
        .field("readReported", &reported.read)
        .field("writeReported", &reported.write)
        .finish()
}

pub(crate) fn cache_read_within_context(
    cache_read: f64,
    used: Option<i64>,
    limit: Option<i64>,
) -> bool {
    limit
        .filter(|limit| *limit > 0)
        .is_none_or(|limit| cache_read <= limit as f64)
        && used.is_none_or(|used| cache_read <= used as f64)
}

pub(super) fn subscription_context(route_id: &str) -> bool {
    matches!(route_id, "claude-agent" | "antigravity-acp")
}

pub(super) fn requires_context_sample(provider_id: &str, mechanism: Option<&str>) -> bool {
    matches!(provider_id, "antigravity" | "anthropic") && mechanism == Some("provider-reported")
}

pub(super) fn mechanism(route_id: &str, provider_id: &str, reported: bool) -> &'static str {
    match route_id {
        "anthropic-messages" | "ai-sdk:@ai-sdk/anthropic" => "anthropic-cache-control",
        "openrouter" | "openrouter-responses" | "ai-sdk:@openrouter/ai-sdk-provider" => {
            "openrouter-cache-control"
        }
        "openai-chat"
        | "openai-responses"
        | "openai-responses-websocket"
        | "openai-codex-responses"
        | "openai-codex-websocket-responses"
        | "openai-compatible-chat"
        | "openai-compatible-responses"
        | "ai-sdk:@ai-sdk/openai" => "openai-prefix-cache",
        "gemini" | "ai-sdk:@ai-sdk/google" | "antigravity-interactions" => "gemini-prefix-cache",
        "claude-agent" | "antigravity-acp" => "provider-reported",
        "unknown" => match provider_id {
            "openai" | "ycoding" => "openai-prefix-cache",
            "openrouter" => "openrouter-cache-control",
            "anthropic" => "anthropic-cache-control",
            "google" => "gemini-prefix-cache",
            "antigravity" => "provider-reported",
            _ => observed(reported),
        },
        _ => observed(reported),
    }
}

fn observed(reported: bool) -> &'static str {
    if reported {
        "provider-reported"
    } else {
        "none"
    }
}

const SECOND_NS: i64 = 1_000_000_000;

fn measured_sample(
    model: &model::Ref,
    timing: &provider_request::Timing,
) -> Option<session_cache_diagnostics::GenerationSpeed> {
    let tokens = timing.generated_tokens?.get();
    let provider = timing.generation_duration_ns.map(|value| value.get());
    let observed = timing
        .observed_generation_duration_ns
        .map(|value| value.get());
    let duration = match provider {
        Some(value) if value >= SECOND_NS => value,
        _ => observed.filter(|value| *value >= SECOND_NS)?,
    };
    let rate = tokens as f64 * 1e9 / duration as f64;
    (tokens > 0 && rate.is_finite() && rate > 0.0).then(|| {
        session_cache_diagnostics::GenerationSpeed {
            model: model.clone(),
            tokens: PositiveInt::new(tokens).expect("positive generated tokens"),
            duration_ns: PositiveInt::new(duration).expect("positive generation duration"),
            tokens_per_second: rate,
            estimated: None,
        }
    })
}

fn estimated_sample(
    model: &model::Ref,
    timing: &provider_request::Timing,
) -> Option<session_cache_diagnostics::GenerationSpeed> {
    let received = timing.received_output.as_ref()?;
    if received.duration_ns.get() < SECOND_NS {
        return None;
    }
    let rate = received.estimated_tokens.get() as f64 * 1e9 / received.duration_ns.get() as f64;
    (rate.is_finite() && rate > 0.0).then(|| session_cache_diagnostics::GenerationSpeed {
        model: model.clone(),
        tokens: received.estimated_tokens,
        duration_ns: received.duration_ns,
        tokens_per_second: rate,
        estimated: Some(true),
    })
}

pub(crate) fn generation_sample(
    model: &model::Ref,
    timing: Option<&provider_request::Timing>,
) -> Option<session_cache_diagnostics::GenerationSpeed> {
    let timing = timing?;
    measured_sample(model, timing).or_else(|| estimated_sample(model, timing))
}

pub fn generation_speed(
    records: &[(model::Ref, Option<provider_request::Timing>)],
) -> Option<session_cache_diagnostics::GenerationSpeedHistory> {
    let newest = &records.last()?.0;
    let candidates = records
        .iter()
        .filter(|(model, _)| model.provider_id == newest.provider_id && model.id == newest.id)
        .filter_map(|(model, timing)| {
            let timing = timing.as_ref()?;
            let counted = measured_sample(model, timing);
            let estimated = estimated_sample(model, timing);
            (counted.is_some() || estimated.is_some()).then_some((counted, estimated))
        })
        .collect::<Vec<_>>();
    let use_measured =
        !candidates.is_empty() && candidates.iter().all(|(counted, _)| counted.is_some());
    let mut recent = candidates
        .into_iter()
        .filter_map(|(counted, estimated)| if use_measured { counted } else { estimated })
        .rev()
        .take(8)
        .collect::<Vec<_>>();
    recent.reverse();
    let latest = recent
        .iter()
        .try_fold((0i64, 0i64), |(tokens, duration), sample| {
            Some((
                tokens.checked_add(sample.tokens.get())?,
                duration.checked_add(sample.duration_ns.get())?,
            ))
        })
        .and_then(|(tokens, duration)| {
            Some(session_cache_diagnostics::GenerationSpeed {
                model: newest.clone(),
                tokens: PositiveInt::new(tokens).ok()?,
                duration_ns: PositiveInt::new(duration).ok()?,
                tokens_per_second: tokens as f64 * 1e9 / duration as f64,
                estimated: recent
                    .iter()
                    .any(|sample| sample.estimated == Some(true))
                    .then_some(true),
            })
        });
    Some(session_cache_diagnostics::GenerationSpeedHistory {
        live: None,
        model: Some(newest.clone()),
        unreported_reason: None,
        latest,
        recent,
    })
}
