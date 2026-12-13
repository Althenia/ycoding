use super::{
    key,
    projector::record_error,
    store::Service,
    usage_activity,
    usage_attribution::{self, Attribution},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::{Arc, Mutex, PoisonError},
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder, model,
    provider_request, session, stringify_json, token_usage, usage_anchor,
};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, KeyPart, Snapshot, Write,
    resources::{
        DiagnosticRequest, DiagnosticRequestTable, Request, RequestTable, Usage,
        UsageAnalyticsRequest, UsageAnalyticsRequestTable, UsageTable,
    },
    session::{Document, JobTable, SessionTable, TaskTable},
    tuple_key,
};

pub(super) const REQUEST_ORDER: &str = "session_provider_request_session_request_idx";

const MAX_REQUEST_CHANGES: usize = 128;

pub(super) struct Accounts {
    index: Mutex<AccountIndex>,
    changed: Mutex<Vec<i64>>,
}

type AccountBinding = (LosslessString, LosslessString);

#[derive(Default)]
struct AccountIndex {
    requests: BTreeMap<i64, AccountBinding>,
    assistants: BTreeMap<AccountBinding, usize>,
    bytes: usize,
}

impl AccountIndex {
    fn replace(&mut self, number: i64, mapping: Option<AccountBinding>) {
        if self.requests.get(&number) == mapping.as_ref() {
            return;
        }
        if let Some(previous) = self.requests.remove(&number) {
            let count = self.assistants.get_mut(&previous).expect("indexed account");
            self.bytes -= previous.0.heap_bytes() + previous.1.heap_bytes();
            *count -= 1;
            if *count == 0 {
                self.assistants.remove(&previous);
            }
        }
        if let Some(binding) = mapping {
            self.bytes += binding.0.heap_bytes() + binding.1.heap_bytes();
            *self.assistants.entry(binding.clone()).or_default() += 1;
            self.requests.insert(number, binding);
        }
    }

    fn weight(&self) -> usize {
        self.bytes * 2
            + (self.requests.len() + self.assistants.len()) * size_of::<(i64, AccountBinding)>() * 2
            + MAX_REQUEST_CHANGES * size_of::<i64>()
    }

    fn load(snapshot: &Snapshot, session: &session::Id) -> Result<Self, Error> {
        let mut index = Self::default();
        let mut after = None;
        loop {
            let page = ycoding_store::resources::requests(
                snapshot,
                session.as_lossless(),
                IndexOrder::Ascending,
                after.as_ref(),
                128,
            )?;
            let done = page.len() < 128;
            after = page.last().map(|row| row.cursor.clone());
            for entry in page {
                let row = entry.record;
                index.replace(
                    row.request,
                    row.connection_identity_digest.zip(row.assistant_message_id),
                );
            }
            if done {
                break;
            }
        }
        Ok(index)
    }

    fn refresh(
        &mut self,
        snapshot: Snapshot,
        owner: &session::Id,
        observed: u64,
        mut changes: Vec<i64>,
    ) -> Result<(), Error> {
        if snapshot.projection_position() != Some(observed) {
            *self = Self::load(&snapshot, owner)?;
            return Ok(());
        }
        changes.sort_unstable();
        changes.dedup();
        let updates = changes
            .into_iter()
            .map(|number| {
                let row = ycoding_store::resources::request_by_number(
                    &snapshot,
                    owner.as_lossless(),
                    number,
                )?;
                Ok((
                    number,
                    row.and_then(|row| {
                        row.connection_identity_digest.zip(row.assistant_message_id)
                    }),
                ))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        drop(snapshot);
        for (number, mapping) in updates {
            self.replace(number, mapping);
        }
        Ok(())
    }
}

impl Accounts {
    pub(super) fn load(snapshot: &Snapshot, session: &session::Id) -> Result<Self, Error> {
        Ok(Self {
            index: Mutex::new(AccountIndex::load(snapshot, session)?),
            changed: Mutex::default(),
        })
    }

    pub(super) fn weight(&self) -> usize {
        self.index
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .weight()
    }

    pub(super) fn observe(&self, owner: &session::Id, keys: &[(&'static str, Vec<u8>)]) -> bool {
        let prefix = key(owner.as_lossless());
        let mut changed = self.changed.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, raw) in keys.iter().filter(|(name, _)| *name == REQUEST_ORDER) {
            let Some(suffix) = raw.strip_prefix(prefix.as_slice()) else {
                continue;
            };
            let Some(bytes) = suffix
                .strip_prefix(&[2])
                .and_then(|bytes| bytes.try_into().ok())
            else {
                return false;
            };
            if changed.len() == MAX_REQUEST_CHANGES {
                return false;
            }
            changed.push(i64::from_be_bytes(bytes) ^ i64::MIN);
        }
        true
    }

    pub(super) fn matching(
        &self,
        client: &Client,
        owner: &session::Id,
        digest: &str,
        observed: u64,
        admit: impl FnOnce(usize),
    ) -> Result<BTreeSet<LosslessString>, Error> {
        let mut index = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        let changes = self
            .changed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if !changes.is_empty() {
            let count = changes.len();
            index.refresh(client.snapshot()?, owner, observed, changes)?;
            self.changed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .drain(..count);
            admit(index.weight());
        }
        Ok(index
            .assistants
            .range((LosslessString::from(digest), LosslessString::from(""))..)
            .take_while(|((account, _), _)| account.as_str() == Some(digest))
            .map(|((_, assistant), _)| assistant.clone())
            .collect())
    }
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
}

pub struct Completion<'a> {
    pub outcome: super::generation_meter::Outcome,
    pub source: &'a str,
    pub agent: &'a ycoding_schema::agent::Id,
    pub invalidation: &'static str,
    pub continuation: &'static str,
    pub attempts: u32,
    pub cache_read_reported: Option<bool>,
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

    pub fn provider_accounts(
        &self,
        session: &session::Id,
        digest: &str,
    ) -> Result<BTreeSet<LosslessString>, Error> {
        self.pipeline.accounts(&self.client, session, digest)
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
                let prefix = key(begin.session.as_lossless());
                let mut latest_request = 0;
                let mut previous = None;
                let mut seen_compaction = false;
                let mut after = None;
                loop {
                    let page = tx.index_range::<RequestTable>(
                        REQUEST_ORDER,
                        IndexQuery {
                            lower: Bound::Unbounded,
                            upper: Bound::Unbounded,
                            prefix: Some(&prefix),
                            order: IndexOrder::Descending,
                            after: after.as_ref(),
                            limit: 128,
                        },
                    )?;
                    let Some(last) = page.last() else {
                        break;
                    };
                    if after.is_none()
                        && let Some(first) = page.first()
                    {
                        latest_request = first.record.request;
                    }
                    after = Some(last.cursor.clone());
                    for entry in page {
                        if entry.record.source.as_str() == Some("step") {
                            previous = Some(entry.record);
                            break;
                        }
                        if entry.record.source.as_str() == Some("compaction") {
                            seen_compaction = true;
                        }
                    }
                    if previous.is_some() {
                        break;
                    }
                }
                let request = ycoding_store::resources::reserve_request(
                    tx,
                    begin.session.as_lossless(),
                    latest_request,
                )?;
                let compacted_since_previous = seen_compaction
                    || previous
                        .as_ref()
                        .map(|previous| compaction_since_previous(tx, previous))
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
    let kind = if previous.usage_reported.is_some() {
        "session.provider.request.recorded.2"
    } else {
        "session.provider.request.recorded.1"
    };
    let prefix = tuple_key(&[
        KeyPart::String(&previous.session_id),
        KeyPart::String(&kind.into()),
    ]);
    let mut after = None;
    loop {
        let page = tx.index_range::<ycoding_store::session::EventTable>(
            "event_aggregate_type_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if let Some(event) = page.iter().find(|entry| matches!(&entry.record.data, JsonValue::Object(fields) if fields.get(&"id".into()) == Some(&JsonValue::String(previous.id.clone())))) {
            return Ok(Some(event.record.seq));
        }
        let Some(last) = page.last() else {
            return Ok(None);
        };
        after = Some(last.cursor.clone());
    }
}

fn compaction_since_previous(tx: &mut Write<'_>, previous: &Request) -> Result<bool, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(&"ended".into()),
        KeyPart::Null,
        KeyPart::String(&previous.session_id),
    ]);
    let mut after = None;
    loop {
        let page = tx.index_range::<JobTable>(
            "session_compaction_job_recovery_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if page.iter().any(|entry| {
            entry
                .record
                .time_ended
                .is_some_and(|time| time > previous.time_created)
        }) {
            return Ok(true);
        }
        let Some(last) = page.last() else {
            return Ok(false);
        };
        after = Some(last.cursor.clone());
    }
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
    Ok(ObjectEncoder::new()
        .field("id", &pending.id)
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
        .field("request", &(pending.request as f64))
        .field("attempts", &(completion.attempts.max(1) as f64))
        .field("invalidation", completion.invalidation)
        .field("continuation", completion.continuation)
        .optional("cacheReadReported", &completion.cache_read_reported)
        .field("usageReported", &completion.usage_reported)
        .optional("timing", &completion.timing)
        .field("outcome", completion.outcome.as_str())
        .optional("cost", &completion.cost)
        .field("tokens", completion.tokens)
        .field("time", &(completion.time as f64))
        .optional("usageAnchor", &pending.usage_anchor)
        .finish())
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
        .field::<ycoding_schema::schema::PositiveInt>("attempts")
        .map_err(record_error)?
        .get();
    let reported: Option<bool> = object.optional("cacheReadReported").map_err(record_error)?;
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
    let tokens_document = Document::from_domain(&tokens)?;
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
    usage.cost = match (usage.cost, cost.as_ref()) {
        (current, None) => current,
        (current, Some(cost)) => Some(current.unwrap_or(0.0) + cost.get()),
    };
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
