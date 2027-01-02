use super::{key, store::Service};
use std::ops::Bound;
use ycoding_ai::cache;
use ycoding_schema::{
    DomainDecode, JsonPath, LosslessString, ObjectDecoder, model, money, schema::NonNegativeInt,
    session, session_cache_diagnostics as cache_diagnostics, session_message, token_usage,
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Snapshot,
    session::{DiagnosticMessage, DiagnosticMessageTable},
    tuple_key,
};

#[derive(Clone)]
pub struct StepDiagnostics {
    pub info: cache_diagnostics::Info,
    pub occupancy: Option<NonNegativeInt>,
}

pub(super) struct Current {
    step: Option<StepDiagnostics>,
    reverted: bool,
}

impl Service {
    pub(crate) fn generation_speed(
        &self,
        id: &session::Id,
        current: (model::Ref, Option<ycoding_schema::provider_request::Timing>),
        activity: &crate::generation_activity::Service,
    ) -> Result<Option<cache_diagnostics::GenerationSpeedHistory>, Error> {
        let snapshot = self.client.snapshot()?;
        let mut records =
            super::provider_request::recent_steps_in(&snapshot, id, &current.0, None)?;
        records.push((
            current.0,
            current
                .1
                .map(|timing| ycoding_schema::provider_request::Timing {
                    received_output: timing.received_output,
                    estimated_tokens: None,
                    estimated_generation_duration_ns: None,
                    first_output_ms: None,
                    total_ms: None,
                    retry_wait_ms: None,
                    prompt_eval_duration_ns: None,
                    generation_duration_ns: None,
                    observed_generation_duration_ns: None,
                    generated_tokens: None,
                    load_duration_ns: None,
                }),
        ));
        let mut history = generation_speed(&records);
        if let Some(history) = &mut history
            && let Some(active) = active_speed(&snapshot, id, activity)?
        {
            history.live = active.live;
        }
        Ok(history)
    }
    /// Diagnostics at the Session's own revert boundary, read from one snapshot.
    pub fn current_diagnostics(
        &self,
        id: &session::Id,
        activity: &crate::generation_activity::Service,
    ) -> Result<Option<cache_diagnostics::Info>, Error> {
        let cached = self.pipeline.current_diagnostics(&self.client, id)?;
        let Some(step) = &cached.step else {
            return Ok(None);
        };
        let mut info = step.info.clone();
        if !cached.reverted
            && let Some((model, live)) = activity.current(id)
        {
            if let Some(speed) = &mut info.generation_speed
                && speed.model.as_ref() == Some(&model)
            {
                speed.live = Some(
                    cache_diagnostics::GenerationLive::decode(&live)
                        .map_err(super::projector::record_error)?,
                );
            } else {
                let snapshot = self.client.snapshot()?;
                let current = Current::load(&snapshot, id)?;
                let Some(step) = current.step else {
                    return Ok(None);
                };
                info = step.info;
                if !current.reverted
                    && let Some(speed) = active_speed_for_session(&snapshot, id, activity)?
                {
                    info.generation_speed = Some(speed);
                }
            }
        }
        Ok(Some(info))
    }

    pub fn diagnostics(
        &self,
        id: &session::Id,
        boundary: Option<&session_message::Id>,
        activity: &crate::generation_activity::Service,
    ) -> Result<Option<cache_diagnostics::Info>, Error> {
        if boundary.is_none() && activity.current(id).is_none() {
            return Ok(self.step_diagnostics(id)?.map(|step| step.info));
        }
        diagnostics_in(&self.client.snapshot()?, id, boundary, activity)
    }

    pub fn step_diagnostics(&self, id: &session::Id) -> Result<Option<StepDiagnostics>, Error> {
        Ok(self
            .pipeline
            .step_diagnostics(&self.client, id)?
            .as_ref()
            .clone())
    }
}

pub(super) fn weight(step: &Option<StepDiagnostics>) -> usize {
    size_of::<Option<StepDiagnostics>>()
        + step.as_ref().map_or(0, |step| info_heap_bytes(&step.info))
}

fn model_ref_bytes(model: &model::Ref) -> usize {
    model.id.heap_bytes()
        + model.provider_id.0.heap_bytes()
        + model.variant.as_ref().map_or(0, LosslessString::heap_bytes)
        + model
            .profile
            .as_ref()
            .map_or(0, |profile| profile.0.heap_bytes())
}

fn info_heap_bytes(info: &cache_diagnostics::Info) -> usize {
    let mut bytes = model_ref_bytes(&info.model);
    if let Some(requests) = &info.requests {
        bytes += requests
            .latest_namespace
            .as_ref()
            .map_or(0, LosslessString::heap_bytes);
        if let Some(models) = &requests.models {
            bytes += models.capacity() * size_of::<ycoding_schema::provider_request::ModelSpend>()
                + models
                    .iter()
                    .map(|spend| model_ref_bytes(&spend.model))
                    .sum::<usize>();
        }
    }
    if let Some(speed) = &info.generation_speed {
        if let Some(live) = &speed.live {
            bytes += live.request_id.as_lossless().heap_bytes()
                + live
                    .sample
                    .as_ref()
                    .map_or(0, |sample| model_ref_bytes(&sample.model))
                + live
                    .final_sample
                    .as_ref()
                    .map_or(0, |sample| model_ref_bytes(&sample.model));
        }
        bytes += speed.model.as_ref().map_or(0, model_ref_bytes)
            + speed
                .unreported_reason
                .as_ref()
                .map_or(0, LosslessString::heap_bytes)
            + speed
                .latest
                .as_ref()
                .map_or(0, |sample| model_ref_bytes(&sample.model))
            + speed.recent.capacity() * size_of::<cache_diagnostics::GenerationSpeed>()
            + speed
                .recent
                .iter()
                .map(|sample| model_ref_bytes(&sample.model))
                .sum::<usize>();
    }
    bytes
}

impl Current {
    pub(super) fn weight(&self) -> usize {
        weight(&self.step)
    }

    pub(super) fn load(snapshot: &Snapshot, id: &session::Id) -> Result<Self, Error> {
        let Some(row) =
            snapshot.get::<ycoding_store::session::SessionTable>(&key(id.as_lossless()))?
        else {
            return Ok(Self {
                step: None,
                reverted: false,
            });
        };
        let boundary = row
            .revert
            .as_ref()
            .map(|revert| revert.domain())
            .transpose()?
            .map(|revert: ycoding_schema::session_revert::Revert| revert.message_id);
        Ok(Self {
            step: read(snapshot, id, boundary.as_ref())?,
            reverted: boundary.is_some(),
        })
    }
}

fn diagnostics_in(
    snapshot: &Snapshot,
    id: &session::Id,
    boundary: Option<&session_message::Id>,
    activity: &crate::generation_activity::Service,
) -> Result<Option<cache_diagnostics::Info>, Error> {
    let mut diagnostics = read(snapshot, id, boundary)?.map(|step| step.info);
    if boundary.is_none()
        && let Some(diagnostics) = &mut diagnostics
        && let Some(live) = active_speed(snapshot, id, activity)?
    {
        diagnostics.generation_speed = Some(live);
    }
    Ok(diagnostics)
}

pub(crate) fn active_speed(
    snapshot: &Snapshot,
    id: &session::Id,
    activity: &crate::generation_activity::Service,
) -> Result<Option<cache_diagnostics::GenerationSpeedHistory>, Error> {
    if snapshot
        .get::<ycoding_store::session::SessionTable>(&key(id.as_lossless()))?
        .is_none_or(|row| row.revert.is_some())
    {
        return Ok(None);
    }
    active_speed_for_session(snapshot, id, activity)
}

pub(crate) fn active_speed_for_session(
    snapshot: &Snapshot,
    id: &session::Id,
    activity: &crate::generation_activity::Service,
) -> Result<Option<cache_diagnostics::GenerationSpeedHistory>, Error> {
    let Some((model, live)) = activity.current(id) else {
        return Ok(None);
    };
    let mut records = super::provider_request::recent_steps_in(snapshot, id, &model, None)?;
    records.push((model, None));
    let mut history = generation_speed(&records).expect("active model registered");
    history.live = Some(
        cache_diagnostics::GenerationLive::decode(&live).map_err(super::projector::record_error)?,
    );
    Ok(Some(history))
}

pub(super) fn read(
    snapshot: &Snapshot,
    id: &session::Id,
    boundary: Option<&session_message::Id>,
) -> Result<Option<StepDiagnostics>, Error> {
    let Some(assistant) = measured_before(snapshot, id, boundary)? else {
        return Ok(None);
    };
    let data = assistant
        .measured
        .as_ref()
        .ok_or(Error::Incompatible("missing assistant diagnostics"))?;
    let path = JsonPath::default();
    let object = ObjectDecoder::new(data, &path).map_err(super::projector::record_error)?;
    let tokens: Option<token_usage::Info> = object
        .optional("tokens")
        .map_err(super::projector::record_error)?;
    let Some(tokens) = tokens else {
        return Ok(None);
    };
    let diagnostics: Option<session_message::Diagnostics> = object
        .optional("diagnostics")
        .map_err(super::projector::record_error)?;
    let model: model::Ref = object
        .field("model")
        .map_err(super::projector::record_error)?;
    let context_used = diagnostics.as_ref().and_then(|value| value.context_used);
    let provider_cache = diagnostics
        .as_ref()
        .and_then(|value| value.provider_cache.as_ref());
    let estimate_occupancy = !super::cache_diagnostics::requires_context_sample(
        model.provider_id.0.as_str().unwrap_or_default(),
        provider_cache.and_then(|cache| cache.mechanism.0.as_str()),
    );
    let mut estimated_cost: Option<money::Usd> = object
        .optional("cost")
        .map_err(super::projector::record_error)?;
    if estimated_cost
        .as_ref()
        .is_some_and(|cost| cost.get() == 0.0)
        && let Some(record) = super::provider_request::newest_step_of(snapshot, id, &assistant.id)?
        && record.cost.is_none()
    {
        estimated_cost = None;
    }
    let mut diagnostics = calculate(Calculation {
        model,
        tokens,
        estimated_cost,
        context_used,
        estimate_occupancy,
        context_limit: diagnostics.as_ref().and_then(|value| value.context_limit),
        context_breakdown: diagnostics
            .as_ref()
            .and_then(|value| value.context_breakdown.clone()),
        provider_cache: diagnostics.and_then(|value| value.provider_cache),
    })?;
    diagnostics.requests = Some(super::provider_request::summary_in(snapshot, id)?);
    let selected = if boundary.is_none() {
        snapshot
            .get::<ycoding_store::session::SessionTable>(&key(id.as_lossless()))?
            .and_then(|row| row.model)
            .map(|model| model.domain())
            .transpose()?
    } else {
        None
    };
    diagnostics.generation_speed = settled_speed(
        snapshot,
        id,
        selected.as_ref().unwrap_or(&diagnostics.model),
        boundary.map(|_| &assistant.id),
    )?;
    Ok(Some(StepDiagnostics {
        occupancy: (context_used.is_some() || estimate_occupancy)
            .then_some(diagnostics.context.total),
        info: diagnostics,
    }))
}

fn measured_before(
    snapshot: &Snapshot,
    id: &session::Id,
    boundary: Option<&session_message::Id>,
) -> Result<Option<DiagnosticMessage>, Error> {
    let prefix = key(id.as_lossless());
    let at = |seq| tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::I64(seq)]);
    let anchor = if let Some(boundary) = boundary {
        let Some(row) = snapshot
            .get::<DiagnosticMessageTable>(&key(boundary.as_lossless()))?
            .filter(|row| &row.session_id == id.as_lossless())
        else {
            return Ok(None);
        };
        Some(at(row.seq))
    } else {
        None
    };
    let newest = |index: &str,
                  lower: Bound<Vec<u8>>,
                  upper: Option<&[u8]>|
     -> Result<Option<DiagnosticMessage>, Error> {
        Ok(snapshot
            .index_range::<DiagnosticMessageTable>(
                index,
                IndexQuery {
                    lower: lower.as_ref().map(Vec::as_slice),
                    upper: upper.map_or(Bound::Unbounded, Bound::Excluded),
                    prefix: Some(&prefix),
                    order: IndexOrder::Descending,
                    after: None,
                    limit: 1,
                },
            )?
            .pop()
            .map(|entry| entry.record))
    };
    let floor = if let Some(completed) = newest(
        "session_diagnostic_message_completed_idx",
        Bound::Unbounded,
        anchor.as_deref(),
    )? {
        Bound::Excluded(at(completed.seq))
    } else if let Some(legacy) = super::history::latest_compaction(snapshot, id)? {
        Bound::Included(at(legacy))
    } else {
        Bound::Unbounded
    };
    newest(
        "session_diagnostic_message_measured_idx",
        floor,
        anchor.as_deref(),
    )
}

pub(super) fn settled_speed(
    snapshot: &Snapshot,
    id: &session::Id,
    selected: &model::Ref,
    boundary_assistant: Option<&LosslessString>,
) -> Result<Option<cache_diagnostics::GenerationSpeedHistory>, Error> {
    let before = boundary_assistant
        .map(|assistant| super::provider_request::newest_step_of(snapshot, id, assistant))
        .transpose()?
        .map(|request| request.map_or(1, |request| request.request + 1));
    let mut records = super::provider_request::recent_steps_in(snapshot, id, selected, before)?;
    records.push((selected.clone(), None));
    Ok(generation_speed(&records))
}

pub fn generation_speed(
    records: &[(model::Ref, Option<ycoding_schema::provider_request::Timing>)],
) -> Option<cache_diagnostics::GenerationSpeedHistory> {
    super::cache_diagnostics::generation_speed(records)
}

pub(crate) struct Calculation {
    pub model: model::Ref,
    pub tokens: token_usage::Info,
    pub estimated_cost: Option<money::Usd>,
    pub context_used: Option<NonNegativeInt>,
    pub estimate_occupancy: bool,
    pub context_limit: Option<NonNegativeInt>,
    pub context_breakdown: Option<cache_diagnostics::ContextBreakdown>,
    pub provider_cache: Option<cache_diagnostics::ProviderCache>,
}

pub(crate) fn calculate(input: Calculation) -> Result<cache_diagnostics::Info, Error> {
    let uncached_input = input.tokens.input.get().max(0.0);
    let output = input.tokens.output.get().max(0.0);
    let reasoning = input.tokens.reasoning.get().max(0.0);
    let cache_read = input.tokens.cache.read.get().max(0.0);
    let cache_write = input.tokens.cache.write.get().max(0.0);
    let eligible = uncached_input + cache_read + cache_write;
    let total = match input.context_used {
        Some(used) => used.get() as f64,
        None if input.estimate_occupancy => eligible + output + reasoning,
        None => 0.0,
    };
    let limit = input
        .context_limit
        .filter(|_| input.context_used.is_some() || input.estimate_occupancy)
        .map(NonNegativeInt::get)
        .filter(|limit| *limit > 0);
    let read_reported = input
        .provider_cache
        .as_ref()
        .map_or(cache_read > 0.0, |cache| cache.read_reported)
        && super::cache_diagnostics::cache_read_within_context(
            cache_read,
            input.context_used.map(NonNegativeInt::get),
            input.context_limit.map(NonNegativeInt::get),
        );
    let write_reported = input
        .provider_cache
        .as_ref()
        .map_or(cache_write > 0.0, |cache| cache.write_reported);
    let mechanism = input.provider_cache.map_or_else(
        || {
            cache_diagnostics::Mechanism(
                super::cache_diagnostics::mechanism(
                    "unknown",
                    input.model.provider_id.0.as_str().unwrap_or_default(),
                    read_reported || write_reported,
                )
                .into(),
            )
        },
        |cache| cache.mechanism,
    );
    let minimum_tokens = input
        .model
        .id
        .as_str()
        .and_then(cache::profile)
        .map(|profile| i64::from(profile.minimum_tokens));
    let count =
        |value: f64| NonNegativeInt::new(value as i64).map_err(super::projector::record_error);
    Ok(cache_diagnostics::Info {
        model: input.model,
        context_breakdown: input.context_breakdown,
        context: cache_diagnostics::Context {
            total: count(total)?,
            limit: limit.map(|limit| count(limit as f64)).transpose()?,
            remaining: limit
                .map(|limit| count((limit as f64 - total).max(0.0)))
                .transpose()?,
            percent: limit.map(|limit| (total / limit as f64 * 100.0).round()),
        },
        tokens: cache_diagnostics::Tokens {
            uncached_input: count(uncached_input)?,
            output: count(output)?,
            reasoning: count(reasoning)?,
            cache_read: count(cache_read)?,
            cache_write: count(cache_write)?,
        },
        cache: cache_diagnostics::Cache {
            eligible: count(eligible)?,
            hit_ratio: (read_reported && eligible > 0.0).then_some(cache_read / eligible),
            mechanism,
            read_reported,
            write_reported,
            minimum_tokens: minimum_tokens.map(count_i64).transpose()?,
            below_minimum: minimum_tokens.map(|minimum| eligible < minimum as f64),
        },
        estimated_cost: input.estimated_cost,
        requests: None,
        generation_speed: None,
    })
}

fn count_i64(value: i64) -> Result<NonNegativeInt, Error> {
    NonNegativeInt::new(value).map_err(super::projector::record_error)
}
