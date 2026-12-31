use super::{
    key,
    projector::record_error,
    store::Service,
    usage_activity,
    usage_attribution::{self, Attribution},
};
use std::{collections::BTreeSet, ops::Bound, sync::Arc};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder, model,
    provider_request, session, session_message, stringify_json, token_usage, usage_anchor,
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Snapshot, Write,
    resources::{
        DiagnosticRequest, DiagnosticRequestTable, Request, RequestMeasurement, RequestTable,
        Usage, UsageAnalyticsRequest, UsageAnalyticsRequestTable, UsageTable,
    },
    session::{
        Document, SessionTable, TaskTable,
        prepared::{AccountTable, Reset},
    },
    tuple_key,
};

pub(super) const REQUEST_ORDER: &str = "session_provider_request_session_request_idx";

/// The assistant messages in `history`, whose provider state a request may replay.
pub(super) fn assistants<'a>(
    history: impl IntoIterator<Item = &'a session_message::Info>,
) -> BTreeSet<LosslessString> {
    history
        .into_iter()
        .filter_map(|message| match message {
            session_message::Info::Assistant(assistant) => Some(assistant.id.as_lossless().clone()),
            _ => None,
        })
        .collect()
}

#[derive(Clone)]
pub struct Begin {
    pub session: session::Id,
    pub model: model::Ref,
    pub route_id: String,
    pub connection_identity_digest: Option<String>,
    pub prompt_cache_key: String,
    pub system_digest: String,
    pub tool_digest: String,
}

pub(crate) fn summary_in(
    snapshot: &Snapshot,
    id: &session::Id,
) -> Result<provider_request::Summary, Error> {
    let prefix = key(id.as_lossless());
    let end = super::usage_read::upper(&prefix);
    let mut after = None;
    let mut models = Vec::new();
    let mut logical = 0i64;
    let mut physical = 0i64;
    let mut helpers = 0i64;
    let mut continued = 0i64;
    let mut fallback = 0i64;
    let mut input = 0i64;
    let mut output = 0i64;
    let mut reasoning = 0i64;
    let mut cache_read = 0i64;
    let mut cache_write = 0i64;
    let mut cost = None;
    loop {
        let page = snapshot.scan::<UsageTable>(
            after
                .as_ref()
                .map_or(Bound::Included(prefix.as_slice()), |after: &Vec<u8>| {
                    Bound::Excluded(after.as_slice())
                }),
            Bound::Excluded(&end),
            128,
        )?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(tuple_key(&[
            KeyPart::String(&last.session_id),
            KeyPart::String(&last.model_key),
        ]));
        let finished = page.len() < 128;
        for row in page {
            logical += row.logical;
            physical += row.physical;
            helpers += row.helpers;
            continued += row.continued;
            fallback += row.fallback;
            input += row.input;
            output += row.output;
            reasoning += row.reasoning;
            cache_read += row.cache_read;
            cache_write += row.cache_write;
            if let Some(amount) = row.cost {
                *cost.get_or_insert(0.0) += amount;
            }
            models.push((row.model.domain()?, row));
        }
        if finished {
            break;
        }
    }
    let compare = |left: &LosslessString, right: &LosslessString| {
        crate::platform::filesystem::collation::compare(
            &left.code_units().collect::<Vec<_>>(),
            &right.code_units().collect::<Vec<_>>(),
        )
    };
    models.sort_by(|left, right| {
        right
            .1
            .cost
            .partial_cmp(&left.1.cost)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| compare(&left.0.provider_id.0, &right.0.provider_id.0))
            .then_with(|| compare(&left.0.id, &right.0.id))
            .then_with(|| {
                compare(
                    left.0
                        .variant
                        .as_ref()
                        .unwrap_or(&LosslessString::default()),
                    right
                        .0
                        .variant
                        .as_ref()
                        .unwrap_or(&LosslessString::default()),
                )
            })
            .then_with(|| {
                compare(
                    left.0
                        .profile
                        .as_ref()
                        .map(|profile| &profile.0)
                        .unwrap_or(&LosslessString::default()),
                    right
                        .0
                        .profile
                        .as_ref()
                        .map(|profile| &profile.0)
                        .unwrap_or(&LosslessString::default()),
                )
            })
    });
    let tokens = |input: i64, output: i64, reasoning: i64, read: i64, write: i64| {
        ObjectEncoder::new()
            .field("input", &(input as f64))
            .field("output", &(output as f64))
            .field("reasoning", &(reasoning as f64))
            .field(
                "cache",
                &ObjectEncoder::new()
                    .field("read", &(read as f64))
                    .field("write", &(write as f64))
                    .finish(),
            )
            .finish()
    };
    let last = newest_request(snapshot, "session_diagnostic_request_step_idx", &prefix)?;
    let last = last.as_ref();
    provider_request::Summary::decode(
        &ObjectEncoder::new()
            .field("scope", &JsonValue::String("session".into()))
            .field("logical", &(logical as f64))
            .field("physical", &(physical as f64))
            .field("helpers", &(helpers as f64))
            .field("continued", &(continued as f64))
            .field("fallback", &(fallback as f64))
            .optional("cost", &cost)
            .optional(
                "models",
                &(!models.is_empty()).then(|| {
                    JsonValue::Array(
                        models
                            .iter()
                            .map(|(model, row)| {
                                ObjectEncoder::new()
                                    .field("model", model)
                                    .field("requests", &(row.logical as f64))
                                    .field(
                                        "tokens",
                                        &tokens(
                                            row.input,
                                            row.output,
                                            row.reasoning,
                                            row.cache_read,
                                            row.cache_write,
                                        ),
                                    )
                                    .optional("cost", &row.cost)
                                    .optional(
                                        "costProvenance",
                                        &row.cost.map(|_| LosslessString::from("recorded")),
                                    )
                                    .finish()
                            })
                            .collect(),
                    )
                }),
            )
            .field(
                "tokens",
                &tokens(input, output, reasoning, cache_read, cache_write),
            )
            .optional(
                "latestInvalidation",
                &last
                    .filter(|row| row.step == 1)
                    .map(|row| row.invalidation.clone()),
            )
            .optional("latestNamespace", &last.map(|row| row.namespace.clone()))
            .optional(
                "latestTiming",
                &last.and_then(|row| row.timing.as_ref().map(|timing| timing.value().clone())),
            )
            .finish(),
    )
    .map_err(record_error)
}

pub(crate) fn recent_steps_in(
    snapshot: &Snapshot,
    id: &session::Id,
    selected: &model::Ref,
    before: Option<i64>,
) -> Result<Vec<(model::Ref, Option<provider_request::Timing>)>, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(id.as_lossless()),
        KeyPart::String(&selected.provider_id.0),
        KeyPart::String(&selected.id),
    ]);
    let ceiling =
        before.map(|before| [prefix.as_slice(), &tuple_key(&[KeyPart::I64(before)])].concat());
    snapshot
        .index_range::<DiagnosticRequestTable>(
            "session_diagnostic_request_sample_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: ceiling.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: 8,
            },
        )?
        .into_iter()
        .rev()
        .map(|row| {
            let model = row.record.model.domain()?;
            let timing = row
                .record
                .timing
                .as_ref()
                .map(Document::domain)
                .transpose()?;
            if super::cache_diagnostics::generation_sample(&model, timing.as_ref()).is_none() {
                return Err(Error::Incompatible("invalid generation sample index"));
            }
            Ok((model, timing))
        })
        .collect()
}

fn newest_request(
    snapshot: &Snapshot,
    index: &str,
    prefix: &[u8],
) -> Result<Option<DiagnosticRequest>, Error> {
    Ok(snapshot
        .index_range::<DiagnosticRequestTable>(
            index,
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
        .map(|entry| entry.record))
}

pub(crate) fn newest_step_of(
    snapshot: &Snapshot,
    id: &session::Id,
    assistant: &LosslessString,
) -> Result<Option<DiagnosticRequest>, Error> {
    newest_request(
        snapshot,
        "session_diagnostic_request_assistant_idx",
        &tuple_key(&[
            KeyPart::String(id.as_lossless()),
            KeyPart::String(assistant),
        ]),
    )
}

#[derive(Clone)]
pub struct Pending {
    pub id: provider_request::Id,
    pub request: i64,
    pub default_invalidation: &'static str,
    pub(crate) instruction_reset: bool,
    pub usage_anchor: Option<usage_anchor::Ref>,
    _activity: Arc<usage_activity::Contribution>,
    exposure:
        Arc<std::sync::Mutex<std::collections::BTreeMap<u32, super::recall::ContextEvidence>>>,
    final_context: Option<super::recall::ContextEvidence>,
    usage: Option<super::usage::AttemptUsage>,
}

impl Pending {
    pub(crate) fn record_exposure(&self, attempt: u32, context: super::recall::ContextEvidence) {
        if attempt == 0 {
            return;
        }
        let mut attempts = self.exposure.lock().unwrap_or_else(|e| e.into_inner());
        attempts.entry(attempt).or_insert(context);
        if attempts.len() > provider_request::MAX_CONTEXT_ATTEMPTS {
            attempts.pop_first();
        }
    }

    pub(crate) fn with_context(mut self, context: super::recall::ContextEvidence) -> Self {
        self.final_context = Some(context);
        self
    }

    pub(crate) fn with_usage(mut self, usage: super::usage::AttemptUsage) -> Self {
        self.usage = Some(usage);
        self
    }

    fn measured(&self, fields: ObjectEncoder, attempts: u32) -> ObjectEncoder {
        let Some(usage) = self.usage else {
            return fields;
        };
        if attempts > 0
            && let Some(context) = self.final_context
        {
            self.record_exposure(attempts, context);
        }
        let tracked = self.exposure.lock().unwrap_or_else(|e| e.into_inner());
        let exposures = tracked
            .range(..=attempts)
            .map(|(&ordinal, context)| {
                let channel = |count: super::recall::ContextCount| {
                    (count != super::recall::ContextCount::default()).then(|| {
                        ObjectEncoder::new()
                            .field("fresh", &f64::from(count.fresh))
                            .field("replayed", &f64::from(count.replayed))
                            .field("retained", &f64::from(count.retained))
                            .field("tokens", &f64::from(count.tokens))
                            .finish()
                    })
                };
                ObjectEncoder::new()
                    .field("attempt", &f64::from(ordinal))
                    .optional("recall", &context.recall)
                    .optional("harness", &context.harness)
                    .optional("memory", &channel(context.memory))
                    .optional("skills", &channel(context.skills))
                    .optional("lessons", &channel(context.lessons))
                    .optional("notice", &channel(context.notice))
                    .optional("delegated", &channel(context.delegated))
                    .optional("other", &channel(context.other))
                    .field("withheld", &f64::from(context.withheld))
                    .field("dropped", &f64::from(context.dropped))
                    .finish()
            })
            .collect::<Vec<_>>();
        fields
            .field("measurementVersion", &2.0)
            .field("exposures", &exposures)
            .field("pricedAttempts", &f64::from(usage.priced_attempts))
            .field("reportedAttempts", &f64::from(usage.reported_attempts))
            .optional("knownCost", &usage.known_cost)
    }
}

pub struct Completion<'a> {
    pub outcome: super::generation_meter::Outcome,
    pub source: &'a str,
    pub agent: &'a ycoding_schema::agent::Id,
    pub invalidation: &'static str,
    pub continuation: &'static str,
    pub attempts: u32,
    pub cache_read_reported: Option<bool>,
    pub cache_write_reported: Option<bool>,
    pub usage_reported: bool,
    pub timing: Option<JsonValue>,
    pub cost: Option<f64>,
    pub tokens: &'a JsonValue,
    pub time: i64,
}

impl Service {
    pub(crate) async fn begin_provider_request_attributed_with_id(
        &self,
        begin: &Begin,
        id: provider_request::Id,
        attribution: Attribution,
    ) -> Result<Pending, Error> {
        self.begin_provider_request_with_pending_id(begin, id, attribution)
            .await
    }

    pub fn telemetry_enabled(&self) -> Result<bool, Error> {
        Ok(self
            .client
            .snapshot()?
            .get::<ycoding_store::resources::ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))?
            .is_some_and(|row| row.enabled == 1))
    }

    /// The messages among `assistants` that were answered through the account `digest`.
    pub fn provider_accounts(
        &self,
        session: &session::Id,
        digest: &str,
        assistants: &BTreeSet<LosslessString>,
    ) -> Result<BTreeSet<LosslessString>, Error> {
        let snapshot = self.client.projection_snapshot()?;
        let digest = LosslessString::from(digest);
        let mut matches = BTreeSet::new();
        for assistant in assistants {
            let row = tuple_key(&[
                KeyPart::String(session.as_lossless()),
                KeyPart::String(&digest),
                KeyPart::String(assistant),
            ]);
            if snapshot.get::<AccountTable>(&row)?.is_some() {
                matches.insert(assistant.clone());
            }
        }
        Ok(matches)
    }

    pub async fn begin_provider_request(&self, begin: &Begin) -> Result<Pending, Error> {
        self.begin_provider_request_with_pending_id(begin, new_id()?, Attribution::Unset)
            .await
    }

    pub async fn begin_provider_request_attributed(
        &self,
        begin: &Begin,
        attribution: Attribution,
    ) -> Result<Pending, Error> {
        self.begin_provider_request_with_pending_id(begin, new_id()?, attribution)
            .await
    }
}

pub(crate) fn new_id() -> Result<provider_request::Id, Error> {
    let entropy = super::projector::random_event_id()?;
    provider_request::Id::new(format!(
        "prq_{}",
        entropy
            .as_lossless()
            .to_utf8()
            .unwrap_or_default()
            .trim_start_matches("evt_")
    ))
    .map_err(record_error)
}

impl Service {
    async fn begin_provider_request_with_pending_id(
        &self,
        begin: &Begin,
        id: provider_request::Id,
        attribution: Attribution,
    ) -> Result<Pending, Error> {
        let session = begin.session.clone();
        let usage_anchor =
            usage_attribution::dispatch(&self.client, session.as_lossless(), &attribution).await?;
        let begin = begin.clone();
        let (id, request, default_invalidation, instruction_reset) = self
            .client
            .submit(move |tx| {
                let (request, latest) = reserve(tx, begin.session.as_lossless())?;
                let previous = match latest {
                    Some(row) if row.source.as_str() == Some("step") => Some(row),
                    Some(_) => latest_step(tx, begin.session.as_lossless())?
                        .map(|step| {
                            tx.get::<RequestTable>(&key(&step.id))?
                                .ok_or(Error::Incompatible("missing indexed Step request"))
                        })
                        .transpose()?,
                    None => None,
                };
                let compacted_since_previous = previous
                    .as_ref()
                    .map(|previous| Reset::compacted_since(tx, previous))
                    .transpose()?
                    .unwrap_or(false);
                let reset_since_previous = previous
                    .as_ref()
                    .map(|previous| instruction_reset_since_previous(tx, previous))
                    .transpose()?
                    .unwrap_or(false);
                let reason =
                    default_invalidation(previous.as_ref(), &begin, compacted_since_previous);
                Ok((
                    id,
                    request,
                    if reset_since_previous && reason == "provider-not-reported" {
                        "prefix-changed"
                    } else {
                        reason
                    },
                    reset_since_previous,
                ))
            })?
            .await?;
        Ok(Pending {
            exposure: Default::default(),
            final_context: None,
            usage: None,
            _activity: Arc::new(usage_activity::request(
                &self.client,
                session,
                usage_anchor.clone(),
            )),
            id,
            request,
            usage_anchor,
            default_invalidation,
            instruction_reset,
        })
    }
}

pub(crate) fn reserve(
    tx: &mut Write<'_>,
    session: &LosslessString,
) -> Result<(i64, Option<Request>), Error> {
    let latest = tx
        .index_range::<RequestTable>(
            REQUEST_ORDER,
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&key(session)),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
        .map(|row| row.record);
    let minimum = latest.as_ref().map_or(0, |row| row.request);
    let request = ycoding_store::resources::reserve_request(tx, session, minimum)?;
    Ok((request, latest))
}

fn instruction_reset_since_previous(tx: &mut Write<'_>, previous: &Request) -> Result<bool, Error> {
    let Some(sequence) = previous_request_position(tx, previous)? else {
        return Ok(false);
    };
    for kind in ["session.moved.1", "session.revert.committed.1"] {
        let prefix = tuple_key(&[
            KeyPart::String(&previous.session_id),
            KeyPart::String(&kind.into()),
        ]);
        if tx
            .index_range::<ycoding_store::session::EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Descending,
                    after: None,
                    limit: 1,
                },
            )?
            .first()
            .is_some_and(|entry| entry.record.seq > sequence)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn previous_request_position(tx: &mut Write<'_>, previous: &Request) -> Result<Option<i64>, Error> {
    if let Some(position) = tx.get::<ycoding_store::resources::KvTable>(&key(
        &ycoding_store::session::request_position_key(&previous.session_id),
    ))? {
        let path = ycoding_schema::JsonPath::default();
        let position = ObjectDecoder::new(position.value.value(), &path).map_err(record_error)?;
        if position
            .field::<LosslessString>("id")
            .map_err(record_error)?
            == previous.id
        {
            return position
                .field::<LosslessString>("seq")
                .map_err(record_error)?
                .as_str()
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|s| *s >= 0)
                .map(Some)
                .ok_or(Error::Rejected("invalid provider request event position"));
        }
    }
    Reset::event_position(tx, previous)
}

pub(super) fn latest_step(
    tx: &mut Write<'_>,
    owner: &LosslessString,
) -> Result<Option<DiagnosticRequest>, Error> {
    let prefix = tuple_key(&[KeyPart::String(owner), KeyPart::I64(1)]);
    Ok(tx
        .index_range::<DiagnosticRequestTable>(
            "session_diagnostic_request_step_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
        .map(|entry| entry.record))
}

fn default_invalidation(
    previous: Option<&Request>,
    begin: &Begin,
    compacted_since_previous: bool,
) -> &'static str {
    let Some(previous) = previous else {
        return "first-request";
    };
    if previous.source.as_str() == Some("compaction") || compacted_since_previous {
        return "compaction-reset";
    }
    if let Ok(model) = previous.model.domain() {
        if model.provider_id != begin.model.provider_id || model.id != begin.model.id {
            return "model-switched";
        }
        if model.variant != begin.model.variant {
            return "model-variant-switched";
        }
        if model.profile != begin.model.profile {
            return "model-switched";
        }
    }
    if previous.system_digest.as_str() != Some(begin.system_digest.as_str()) {
        return "system-prefix-changed";
    }
    if previous.tool_digest.as_str() != Some(begin.tool_digest.as_str()) {
        return "tool-prefix-changed";
    }
    if previous.prompt_cache_key.as_str() == Some(begin.prompt_cache_key.as_str()) {
        return "provider-not-reported";
    }
    "prefix-changed"
}

pub fn recorded_fields(
    begin: &Begin,
    pending: &Pending,
    completion: &Completion,
) -> Result<JsonValue, Error> {
    Ok(pending
        .measured(
            request_fields(begin, &pending.id, pending.request, completion),
            completion.attempts,
        )
        .optional("usageAnchor", &pending.usage_anchor)
        .finish())
}

pub(crate) fn request_fields(
    begin: &Begin,
    id: &provider_request::Id,
    request: i64,
    completion: &Completion,
) -> ObjectEncoder {
    ObjectEncoder::new()
        .field("id", id)
        .optional(
            "connectionIdentityDigest",
            &begin
                .connection_identity_digest
                .as_deref()
                .map(LosslessString::from),
        )
        .field("source", completion.source)
        .field("agent", completion.agent)
        .field("model", &begin.model)
        .field("routeID", begin.route_id.as_str())
        .field("promptCacheKey", begin.prompt_cache_key.as_str())
        .field("systemDigest", begin.system_digest.as_str())
        .field("toolDigest", begin.tool_digest.as_str())
        .field("request", &(request as f64))
        .field("attempts", &f64::from(completion.attempts))
        .field("invalidation", completion.invalidation)
        .field("continuation", completion.continuation)
        .optional("cacheReadReported", &completion.cache_read_reported)
        .optional("cacheWriteReported", &completion.cache_write_reported)
        .field("usageReported", &completion.usage_reported)
        .optional("timing", &completion.timing)
        .field("outcome", completion.outcome.as_str())
        .optional("cost", &completion.cost)
        .field("tokens", completion.tokens)
        .field("time", &(completion.time as f64))
}

pub(super) fn limit_timing(
    tx: &mut Write<'_>,
    kind: &LosslessString,
    data: &JsonValue,
) -> Result<Option<JsonValue>, Error> {
    if !matches!(
        kind.as_str(),
        Some(
            "session.provider.request.recorded.1"
                | "session.provider.request.recorded.2"
                | "session.provider.request.recorded.3"
        )
    ) {
        return Ok(None);
    }
    let JsonValue::Object(fields) = data else {
        return Ok(None);
    };
    let Some(JsonValue::Object(timing)) = fields.get(&"timing".into()) else {
        return Ok(None);
    };
    let Some(raw_time) = fields.get(&"time".into()) else {
        return Ok(None);
    };
    let at = ycoding_schema::schema::DateTimeUtcFromMillis::decode(raw_time)
        .map_err(record_error)?
        .epoch_millis();
    let consent =
        tx.get::<ycoding_store::resources::ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))?;
    let historical = consent.as_ref().is_some_and(|row| row.decided_at > at);
    if !historical
        && consent.is_some_and(|row| {
            row.enabled == 1
                && row.decided_at >= 0
                && row.notice_version == ycoding_schema::telemetry::CURRENT_NOTICE_VERSION
        })
    {
        return Ok(None);
    }
    let private = ["firstOutputMs", "totalMs", "retryWaitMs"];
    if !historical
        && !private
            .iter()
            .any(|name| timing.get(&(*name).into()).is_some())
    {
        return Ok(None);
    }
    let mut fields = fields.clone();
    if let Some(JsonValue::Object(timing)) = fields.get_mut(&"timing".into()) {
        for name in private {
            timing.remove(&name.into());
        }
        if historical || timing.is_empty() {
            fields.remove(&"timing".into());
        }
    }
    Ok(Some(JsonValue::Object(fields)))
}

pub(crate) fn apply(
    tx: &mut Write<'_>,
    object: &ObjectDecoder<'_>,
    session_id: &LosslessString,
) -> Result<(), Error> {
    let id: LosslessString = object.field("id").map_err(record_error)?;
    if tx.get::<RequestTable>(&key(&id))?.is_some() {
        return Ok(());
    }
    let model: model::Ref = object.field("model").map_err(record_error)?;
    let tokens: token_usage::Info = object.field("tokens").map_err(record_error)?;
    let cost: Option<ycoding_schema::money::Usd> = object.optional("cost").map_err(record_error)?;
    let timing: Option<provider_request::Timing> =
        object.optional("timing").map_err(record_error)?;
    let outcome: Option<provider_request::Outcome> =
        object.optional("outcome").map_err(record_error)?;
    let outcome = outcome.map(|outcome| match outcome {
        provider_request::Outcome::Completed => LosslessString::from("completed"),
        provider_request::Outcome::Failed => LosslessString::from("failed"),
        provider_request::Outcome::Cancelled => LosslessString::from("cancelled"),
    });
    let continuation: LosslessString = object.field("continuation").map_err(record_error)?;
    let source: LosslessString = object.field("source").map_err(record_error)?;
    let attempts: i64 = object
        .field::<ycoding_schema::schema::NonNegativeInt>("attempts")
        .map_err(record_error)?
        .get();
    let reported: Option<bool> = object.optional("cacheReadReported").map_err(record_error)?;
    let written: Option<bool> = object
        .optional("cacheWriteReported")
        .map_err(record_error)?;
    let usage_reported = object
        .optional::<bool>("usageReported")
        .map_err(record_error)?
        .map(i64::from);
    let time: ycoding_schema::schema::DateTimeUtcFromMillis =
        object.field("time").map_err(record_error)?;
    let agent: LosslessString = object.field("agent").map_err(record_error)?;
    let prompt_cache_key: LosslessString = object.field("promptCacheKey").map_err(record_error)?;
    let request = object
        .field::<ycoding_schema::schema::PositiveInt>("request")
        .map_err(record_error)?
        .get();
    let invalidation: LosslessString = object.field("invalidation").map_err(record_error)?;
    let usage_anchor: Option<Document<usage_anchor::Ref>> = object
        .optional::<usage_anchor::Ref>("usageAnchor")
        .map_err(record_error)?
        .as_ref()
        .map(Document::from_domain)
        .transpose()?;
    let model_document = Document::from_domain(&model)?;
    let mut tokens_document = Document::from_domain(&tokens)?;
    let measurement = RequestMeasurement::from_fields(object).map_err(record_error)?;
    let known_cost = measurement.as_ref().and_then(|value| value.known_cost);
    if let Some(measurement) = measurement {
        tokens_document = measurement.attach(tokens_document);
    }
    let timing_document = timing.as_ref().map(Document::from_domain).transpose()?;
    let cost = cost.filter(|_| usage_reported != Some(0));
    let cost_value = cost.as_ref().map(|cost| cost.get());
    RequestTable::insert(
        tx,
        &Request {
            id: id.clone(),
            session_id: session_id.clone(),
            input_id: object.optional("inputID").map_err(record_error)?,
            assistant_message_id: object
                .optional("assistantMessageID")
                .map_err(record_error)?,
            connection_identity_digest: object
                .optional("connectionIdentityDigest")
                .map_err(record_error)?,
            source: source.clone(),
            agent: agent.clone(),
            model: model_document.clone(),
            route_id: object.field("routeID").map_err(record_error)?,
            prompt_cache_key: prompt_cache_key.clone(),
            system_digest: object.field("systemDigest").map_err(record_error)?,
            tool_digest: object.field("toolDigest").map_err(record_error)?,
            request,
            attempts,
            invalidation: invalidation.clone(),
            continuation: continuation.clone(),
            cache_read_reported: reported.map(i64::from),
            cache_write_reported: written.map(i64::from),
            usage_reported,
            timing: timing_document.clone(),
            cost: cost_value,
            tokens: tokens_document.clone(),
            time_created: time.epoch_millis(),
            usage_anchor: usage_anchor.clone(),
            outcome: outcome.clone(),
        },
    )?;
    if tx.get::<UsageAnalyticsRequestTable>(&key(&id))?.is_none() {
        let session = tx
            .get::<SessionTable>(&key(session_id))?
            .ok_or(Error::Domain {
                kind: "usage_analytics_session",
                message: "Usage analytics requires the request Session",
            })?;
        let task_path = Document::from_domain(&task_path(tx, session_id)?)?;
        UsageAnalyticsRequestTable::insert(
            tx,
            &UsageAnalyticsRequest {
                id,
                session_id: session_id.clone(),
                project_id: session.project_id,
                directory: session.directory,
                workspace_id: session.workspace_id,
                session_updated: session.time_updated,
                agent,
                source: source.clone(),
                model: model_document,
                usage_anchor,
                task_path,
                request,
                attempts,
                continuation: continuation.clone(),
                invalidation,
                prompt_cache_key: LosslessString::from_utf16(
                    prompt_cache_key.code_units().take(8).collect(),
                ),
                cache_read_reported: reported.map(i64::from),
                cache_write_reported: written.map(i64::from),
                usage_reported,
                tokens: tokens_document,
                cost: cost_value,
                timing: timing_document,
                time_created: time.epoch_millis(),
                outcome,
            },
        )?;
    }
    let model_key = stringify_json(&JsonValue::Array(vec![
        model.provider_id.encode(),
        model.id.encode(),
        model
            .variant
            .as_ref()
            .map_or(JsonValue::Null, |variant| variant.encode()),
        model
            .profile
            .as_ref()
            .map_or(JsonValue::Null, |profile| profile.encode()),
    ]));
    let identity = tuple_key(&[
        KeyPart::String(session_id),
        KeyPart::String(&model_key.clone().into()),
    ]);
    let step = source.as_str() == Some("step");
    let mut usage = tx.get::<UsageTable>(&identity)?.unwrap_or(Usage {
        session_id: session_id.clone(),
        model_key: model_key.into(),
        model: Document::from_domain(&model)?,
        logical: 0,
        physical: 0,
        helpers: 0,
        continued: 0,
        fallback: 0,
        cost: None,
        input: 0,
        output: 0,
        reasoning: 0,
        cache_read: 0,
        cache_write: 0,
    });
    usage.logical += 1;
    usage.physical += attempts;
    usage.helpers += i64::from(!step);
    usage.continued += i64::from(continuation.as_str() == Some("continued"));
    usage.fallback += i64::from(continuation.as_str() == Some("fallback"));
    if let Some(amount) = cost_value.or(known_cost) {
        *usage.cost.get_or_insert(0.0) += amount;
    }
    usage.input += tokens.input.get() as i64;
    usage.output += tokens.output.get() as i64;
    usage.reasoning += tokens.reasoning.get() as i64;
    usage.cache_read += tokens.cache.read.get() as i64;
    usage.cache_write += tokens.cache.write.get() as i64;
    UsageTable::put(tx, &usage)
}

fn task_path(
    tx: &mut Write<'_>,
    session_id: &LosslessString,
) -> Result<Vec<LosslessString>, Error> {
    let mut path = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut current = Some(session_id.clone());
    while let Some(id) = current {
        if !seen.insert(id.clone()) {
            return Err(Error::Domain {
                kind: "usage_task_path",
                message: "Session ancestry contains a cycle",
            });
        }
        let Some(row) = tx.get::<SessionTable>(&key(&id))? else {
            break;
        };
        if tx.get::<TaskTable>(&key(&id))?.is_some() {
            path.push(id);
        }
        current = row.parent_id;
    }
    Ok(path)
}
