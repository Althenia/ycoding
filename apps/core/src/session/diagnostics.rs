use super::{history, key, store::Service};
use std::ops::Bound;
use ycoding_ai::cache;
use ycoding_schema::{
    DomainDecode, JsonPath, JsonValue, LosslessString, ObjectDecoder, model, money,
    schema::NonNegativeInt, session, session_cache_diagnostics as cache_diagnostics,
    session_message, token_usage,
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Snapshot,
    session::{Message, MessageTable},
    tuple_key,
};

const TYPE_INDEX: &str = "session_message_session_type_seq_idx";

pub struct StepDiagnostics {
    pub info: cache_diagnostics::Info,
    pub occupancy: Option<NonNegativeInt>,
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
            super::provider_request::recent_steps_in(&snapshot, id, Some(&current.0), None)?;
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
        let snapshot = self.client.snapshot()?;
        let Some(row) =
            snapshot.get::<ycoding_store::session::SessionTable>(&key(id.as_lossless()))?
        else {
            return Ok(None);
        };
        let boundary = row
            .revert
            .as_ref()
            .map(|revert| revert.domain())
            .transpose()?
            .map(|revert: ycoding_schema::session_revert::Revert| revert.message_id);
        diagnostics_in(&snapshot, id, boundary.as_ref(), activity)
    }

    pub fn diagnostics(
        &self,
        id: &session::Id,
        boundary: Option<&session_message::Id>,
        activity: &crate::generation_activity::Service,
    ) -> Result<Option<cache_diagnostics::Info>, Error> {
        diagnostics_in(&self.client.snapshot()?, id, boundary, activity)
    }

    pub fn step_diagnostics(&self, id: &session::Id) -> Result<Option<StepDiagnostics>, Error> {
        read(&self.client.snapshot()?, id, None)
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
    let mut records = super::provider_request::recent_steps_in(snapshot, id, Some(&model), None)?;
    records.push((model, None));
    let mut history = generation_speed(&records).expect("active model registered");
    history.live = Some(
        cache_diagnostics::GenerationLive::decode(&live).map_err(super::projector::record_error)?,
    );
    Ok(Some(history))
}

fn read(
    snapshot: &Snapshot,
    id: &session::Id,
    boundary: Option<&session_message::Id>,
) -> Result<Option<StepDiagnostics>, Error> {
    let Some(assistant) = measured_before(snapshot, id, boundary)? else {
        return Ok(None);
    };
    let data = &assistant.data;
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
    diagnostics.generation_speed = recent_speed(
        snapshot,
        id,
        boundary,
        &assistant.id,
        &diagnostics.model,
        None,
    )?;
    Ok(Some(StepDiagnostics {
        occupancy: (context_used.is_some() || estimate_occupancy)
            .then_some(diagnostics.context.total),
        info: diagnostics,
    }))
}

pub(crate) fn generation_speed_in(
    snapshot: &Snapshot,
    id: &session::Id,
    boundary: Option<&session_message::Id>,
    selected: Option<&model::Ref>,
) -> Result<Option<cache_diagnostics::GenerationSpeedHistory>, Error> {
    let Some(assistant) = measured_before(snapshot, id, boundary)? else {
        return Ok(None);
    };
    let path = JsonPath::default();
    let measured: model::Ref = ObjectDecoder::new(&assistant.data, &path)
        .map_err(super::projector::record_error)?
        .field("model")
        .map_err(super::projector::record_error)?;
    recent_speed(
        snapshot,
        id,
        boundary,
        &assistant.id,
        &measured,
        Some(selected),
    )
}

fn measured_before(
    snapshot: &Snapshot,
    id: &session::Id,
    boundary: Option<&session_message::Id>,
) -> Result<Option<Message>, Error> {
    let legacy = history::latest_compaction(snapshot, id)?;
    let anchor = match boundary {
        None => None,
        Some(boundary) => {
            let Some(row) = snapshot
                .get::<MessageTable>(&key(boundary.as_lossless()))?
                .filter(|row| &row.session_id == id.as_lossless())
            else {
                return Ok(None);
            };
            Some(row.seq)
        }
    };
    let compaction = completed_compaction(snapshot, id, anchor)?;
    let floor = compaction
        .map(Bound::Excluded)
        .or(legacy.map(Bound::Included));
    latest_measured_assistant(snapshot, id, anchor, floor)
}

fn recent_speed(
    snapshot: &Snapshot,
    id: &session::Id,
    boundary: Option<&session_message::Id>,
    assistant: &LosslessString,
    measured: &model::Ref,
    selected: Option<Option<&model::Ref>>,
) -> Result<Option<cache_diagnostics::GenerationSpeedHistory>, Error> {
    let selected = match (boundary, selected) {
        (None, Some(selected)) => selected.cloned(),
        (Some(_), _) => None,
        (None, None) => snapshot
            .get::<ycoding_store::session::SessionTable>(&key(id.as_lossless()))?
            .and_then(|row| row.model)
            .map(|model| model.domain())
            .transpose()?,
    }
    .unwrap_or_else(|| measured.clone());
    let before = boundary
        .map(|_| super::provider_request::newest_step_of(snapshot, id, assistant))
        .transpose()?
        .map(|request| request.map_or(1, |request| request.request + 1));
    let mut records =
        super::provider_request::recent_steps_in(snapshot, id, Some(&selected), before)?;
    records.push((selected, None));
    Ok(generation_speed(&records))
}

pub fn generation_speed(
    records: &[(model::Ref, Option<ycoding_schema::provider_request::Timing>)],
) -> Option<cache_diagnostics::GenerationSpeedHistory> {
    super::cache_diagnostics::generation_speed(records)
}

pub(super) fn measured_assistant<'a>(
    messages: impl DoubleEndedIterator<Item = &'a session_message::Info>,
    boundary: Option<&session_message::Id>,
) -> Option<&'a session_message::Assistant> {
    let mut newest = messages.rev();
    if let Some(boundary) = boundary {
        newest.find(|message| message.id() == boundary)?;
    }
    newest
        .take_while(|message| {
            !matches!(
                message,
                session_message::Info::Compaction(
                    session_message::Compaction::Completed(_)
                        | session_message::Compaction::CompletedV1(_)
                )
            )
        })
        .find_map(|message| match message {
            session_message::Info::Assistant(assistant) if assistant.tokens.is_some() => {
                Some(assistant.as_ref())
            }
            _ => None,
        })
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

fn type_key(id: &session::Id, type_: &str, seq: i64) -> Vec<u8> {
    tuple_key(&[
        KeyPart::String(id.as_lossless()),
        KeyPart::String(&LosslessString::from(type_)),
        KeyPart::I64(seq),
    ])
}

fn scan(
    snapshot: &Snapshot,
    id: &session::Id,
    type_: &str,
    anchor: Option<i64>,
    floor: Option<Bound<i64>>,
    matches: impl Fn(&Message) -> bool,
) -> Result<Option<Message>, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(id.as_lossless()),
        KeyPart::String(&LosslessString::from(type_)),
    ]);
    let ceiling = anchor.map(|seq| type_key(id, type_, seq));
    let floor = match floor {
        Some(Bound::Included(seq)) => Bound::Included(type_key(id, type_, seq)),
        Some(Bound::Excluded(seq)) => Bound::Excluded(type_key(id, type_, seq)),
        _ => Bound::Unbounded,
    };
    let mut after = None;
    loop {
        let rows = snapshot.index_range::<MessageTable>(
            TYPE_INDEX,
            IndexQuery {
                lower: floor.as_ref().map(Vec::as_slice),
                upper: ceiling.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: after.as_ref(),
                limit: 16,
            },
        )?;
        if let Some(row) = rows.iter().find(|row| matches(&row.record)) {
            return Ok(Some(row.record.clone()));
        }
        if rows.is_empty() {
            return Ok(None);
        }
        after = rows.last().map(|row| row.cursor.clone());
    }
}

fn completed_compaction(
    snapshot: &Snapshot,
    id: &session::Id,
    anchor: Option<i64>,
) -> Result<Option<i64>, Error> {
    scan(snapshot, id, "compaction", anchor, None, |row| {
        matches!(&row.data, JsonValue::Object(data) if data.get(&"status".into()) == Some(&JsonValue::String("completed".into())))
    })
    .map(|row| row.map(|row| row.seq))
}

fn latest_measured_assistant(
    snapshot: &Snapshot,
    id: &session::Id,
    anchor: Option<i64>,
    floor: Option<Bound<i64>>,
) -> Result<Option<Message>, Error> {
    scan(
        snapshot,
        id,
        "assistant",
        anchor,
        floor,
        |row| matches!(&row.data, JsonValue::Object(data) if matches!(data.get(&"tokens".into()), Some(JsonValue::Object(_)))),
    )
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
            hit_ratio: (read_reported && eligible > 0.0).then(|| cache_read / eligible),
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
