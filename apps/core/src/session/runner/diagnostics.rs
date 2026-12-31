use super::{Local, Work, error, publisher};
use crate::session::{
    cache_diagnostics, context_pressure, diagnostics, projector, run_coordinator::Outcome, usage,
};
use ycoding_ai::llm;
use ycoding_schema::{
    DomainDecode, JsonValue,
    money::Usd,
    provider_request::Timing,
    schema::NonNegativeInt,
    session_cache_diagnostics::{ContextBreakdown, ProviderCache},
    token_usage,
};

impl Local {
    pub(super) fn publish_diagnostics(
        &self,
        request: &llm::Request,
        publisher: &publisher::Publisher,
        work: &Work,
    ) -> Outcome {
        let services = &self.0.services;
        let settlement = publisher
            .settlement
            .as_ref()
            .ok_or_else(|| error("stream", "Step finish did not settle"))?;
        let recording = work
            .recording
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let recording = recording
            .as_ref()
            .ok_or_else(|| error("stream", "Step has no request recording"))?;
        if work.context_breakdown.get().is_none() {
            let _ = work.context_breakdown.set(context_breakdown(request)?);
        }
        let (context_used, context_limit) = context(request, settlement);
        let costs = usage::served_costs(
            &recording.costs,
            request,
            Some(settlement),
            services.clock.now(),
        );
        let totals = work.prior_route_usage.add(work.request_usage(
            settlement.usage.as_ref(),
            &costs,
            &request.model.route.id,
            context_used.map(|value| value.get() as f64),
        ));
        let tokens = totals.tokens();
        let timing = self
            .timing(work, settlement.usage.as_ref())?
            .map(|value| Timing::decode(&value))
            .transpose()
            .map_err(projector::record_error)?;
        let mut diagnostics = diagnostics::calculate(diagnostics::Calculation {
            model: recording.tracked.begin.model.clone(),
            tokens: token_usage::Info::decode(&tokens).map_err(projector::record_error)?,
            estimated_cost: totals
                .cost
                .map(Usd::new)
                .transpose()
                .map_err(projector::record_error)?,
            context_used,
            estimate_occupancy: !cache_diagnostics::subscription_context(&request.model.route.id),
            context_limit,
            context_breakdown: work.context_breakdown.get().cloned(),
            provider_cache: Some(
                ProviderCache::decode(&provider_cache(
                    request,
                    recording
                        .tracked
                        .begin
                        .model
                        .provider_id
                        .0
                        .as_str()
                        .unwrap_or_default(),
                    settlement,
                    totals,
                    context_used,
                    context_limit,
                ))
                .map_err(projector::record_error)?,
            ),
        })?;
        diagnostics.generation_speed = services.store.generation_speed(
            &publisher.session,
            (recording.tracked.begin.model.clone(), timing),
            &services.generation,
        )?;
        services
            .events
            .emit(
                crate::event_feed::Data::SessionDiagnosticsUpdated(Box::new(
                    crate::event_feed::ephemeral::Diagnostics {
                        session_id: publisher.session.clone(),
                        diagnostics,
                    },
                )),
                Some(services.location.clone()),
            )
            .map_err(|message| error("stream", &message))
    }
}

pub(super) fn provider_cache(
    request: &llm::Request,
    provider: &str,
    finish: &llm::Finish,
    totals: usage::AttemptUsage,
    used: Option<NonNegativeInt>,
    limit: Option<NonNegativeInt>,
) -> JsonValue {
    let explicit =
        cache_diagnostics::reported(&request.model.route.id, provider, finish.usage.as_ref());
    let read = totals.read_reported
        && totals.usage_reported
        && cache_diagnostics::cache_read_within_context(
            totals.counts[3],
            used.map(NonNegativeInt::get),
            limit.map(NonNegativeInt::get),
        );
    ycoding_schema::ObjectEncoder::new()
        .field("mechanism", explicit.mechanism)
        .field("readReported", &read)
        .field("writeReported", &totals.write_reported)
        .finish()
}

pub(super) fn context(
    request: &llm::Request,
    settlement: &llm::Finish,
) -> (Option<NonNegativeInt>, Option<NonNegativeInt>) {
    let count = |value| NonNegativeInt::decode(&JsonValue::Number(value)).ok();
    let limit = request
        .model
        .defaults
        .context_limit
        .and_then(count)
        .filter(|value| value.get() > 0);
    if cache_diagnostics::subscription_context(&request.model.route.id) {
        use crate::resources::catalog::field;
        let antigravity = request.model.route.id.as_str() == "antigravity-acp";
        let key = if antigravity { "antigravity" } else { "claude" };
        let sample = settlement
            .provider_metadata
            .as_ref()
            .and_then(|metadata| field(metadata, key))
            .and_then(|metadata| field(metadata, "context"));
        let read = |key| {
            sample
                .and_then(|sample| field(sample, key))
                .and_then(|value| NonNegativeInt::decode(value).ok())
        };
        let used = read("used");
        if !antigravity {
            return (used, limit);
        }
        if let (Some(used), Some(size)) = (used, read("size").filter(|size| size.get() > 0)) {
            let effective = limit.map_or(size, |limit| {
                NonNegativeInt::new(size.get().min(limit.get())).expect("non-negative limit")
            });
            return (Some(used), Some(effective));
        }
        return (None, limit);
    }
    let used = settlement
        .usage
        .as_ref()
        .and_then(|usage| {
            usage.total_tokens.or_else(|| {
                usage
                    .input_tokens
                    .zip(usage.output_tokens)
                    .map(|(input, output)| input + output)
            })
        })
        .and_then(count);
    (used, limit)
}

fn context_breakdown(request: &llm::Request) -> Result<ContextBreakdown, ycoding_store::Error> {
    let breakdown = context_pressure::breakdown(context_pressure::Usage {
        system: &request.system,
        tools: &request.tools,
        messages: &request.messages,
    });
    let count = |value| NonNegativeInt::new(value).map_err(projector::record_error);
    Ok(ContextBreakdown {
        system: count(breakdown.system)?,
        tools: count(breakdown.tools)?,
        user: count(breakdown.user)?,
        assistant: count(breakdown.assistant)?,
        reasoning: count(breakdown.reasoning)?,
        tool_calls: count(breakdown.tool_calls)?,
        other: count(breakdown.other)?,
    })
}

pub(super) fn record_provider_context(
    request: &llm::Request,
    finish: &llm::Finish,
    subscription: bool,
    context: crate::session::recall::ContextEvidence,
    cost: Option<f64>,
) {
    use ycoding_store::analytics::operations::{Metric, Outcome, ProviderRoute, record_workload};
    let Some(report) = finish.usage.as_ref() else {
        return;
    };
    let route = match (
        request.model.provider.0.as_str(),
        request.model.route.id.as_str(),
        subscription,
    ) {
        (
            Some("openai"),
            "openai-responses" | "openai-responses-websocket" | "openai-chat",
            false,
        ) => ProviderRoute::OpenaiApi,
        (Some("openai"), "openai-codex-responses" | "openai-codex-websocket-responses", _) => {
            ProviderRoute::Codex
        }
        (Some("anthropic"), "anthropic-messages", false) => ProviderRoute::AnthropicApi,
        (Some("anthropic"), "claude-agent" | "anthropic-messages", true) => {
            ProviderRoute::ClaudeCode
        }
        (Some("google"), "gemini", false) => ProviderRoute::GeminiApi,
        (Some("antigravity"), "antigravity-acp" | "antigravity-interactions", _) => {
            ProviderRoute::Antigravity
        }
        _ => return,
    };
    let cohort = route.context(context.recall, context.harness);
    let observe = |metric, value: Option<f64>| {
        if let Some(value) = value.filter(|n| n.is_finite() && *n >= 0.0) {
            record_workload(metric, value.round() as u64, Outcome::Ok, cohort, 0);
        }
    };
    observe(Metric::ProviderInputTokens, report.non_cached_input_tokens);
    observe(Metric::ProviderOutputTokens, report.output_tokens);
    observe(
        Metric::ProviderCacheReadTokens,
        report.cache_read_input_tokens,
    );
    observe(
        Metric::ProviderCacheWriteTokens,
        report.cache_write_input_tokens,
    );
    observe(
        Metric::ProviderCacheHit,
        report
            .cache_read_input_tokens
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(|n| f64::from(n > 0.0)),
    );
    observe(
        Metric::ProviderEstimatedMicrousd,
        cost.map(|usd| usd * 1_000_000.0),
    );
    observe(
        Metric::ProviderRetentionSeconds,
        usage::requested_retention(request),
    );
}
