use super::codec::{Document, Field, check, key, require, table};
use crate::{Error, IndexDefinition, KeyPart, TableSpec, tuple_key};
use ycoding_schema::{
    JsonValue, LosslessString, credential, domain, model, provider_request, provider_usage,
    telemetry, token_usage, usage_anchor,
};

#[derive(Clone, PartialEq)]
pub struct Secret(Document<credential::Value>);

impl Secret {
    pub fn new(value: JsonValue) -> Result<Self, Error> {
        Document::new(value)
            .map(Self)
            .map_err(|_| Error::Rejected("invalid credential value"))
    }
    pub fn value(&self) -> &JsonValue {
        self.0.value()
    }
    pub fn domain(&self) -> Result<credential::Value, Error> {
        self.0
            .domain()
            .map_err(|_| Error::Rejected("invalid credential value"))
    }
}
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}
impl std::fmt::Display for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}
impl Field for Secret {
    fn encode(&self, bytes: &mut Vec<u8>) -> Result<(), Error> {
        self.0.encode(bytes)
    }
    fn decode(input: &mut &[u8]) -> Result<Self, Error> {
        Document::decode(input)
            .map(Self)
            .map_err(|_| Error::Rejected("invalid credential encoding"))
    }
}

table!(CredentialTable, Credential, "credential", {
    id: LosslessString, integration_id: Option<LosslessString>, label: LosslessString, value: Secret,
    connector_id: Option<LosslessString>, method_id: Option<LosslessString>, active: Option<i64>,
    generation: i64, account_generation: i64, time_created: i64, time_updated: i64
}, r, key(&r.id), &[IndexDefinition::secondary("credential_integration_created_idx")], index, match index.name {
    "credential_integration_created_idx" => Ok(r.integration_id.as_ref().filter(|id| !id.is_empty()).map(|id| tuple_key(&[KeyPart::String(id), KeyPart::I64(r.time_created)]))),
    _ => Err(Error::UnregisteredIndex),
}, {
    check(r.generation >= 0, "credential_generation_check")?;
    check(r.account_generation >= 0, "credential_account_generation_check")
}, tx, { let _ = tx; });

table!(KvTable, Kv, "kv", {
    key: LosslessString, value: Document<domain::Json>, time_created: i64, time_updated: i64
}, r, key(&r.key), &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, Ok::<_, Error>(()), tx, { let _ = tx; });

table!(ExternalInvocationTable, ExternalInvocation, "external_invocation", {
    id: LosslessString, source: Document<domain::Json>, target_session_id: Option<LosslessString>,
    name: LosslessString, request_digest: LosslessString, state: LosslessString,
    cancel_requested: i64, nested: Document<domain::Json>, outcome: Option<Document<domain::Json>>,
    time_created: i64, time_updated: i64
}, r, key(&r.id), &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, {
    check(sql_digest(&r.id), "external_invocation_id_check")?;
    check(sql_digest(&r.request_digest), "external_invocation_request_digest_check")?;
    check(visible_nonempty(&r.name), "external_invocation_name_check")?;
    check(matches!(r.state.as_str(), Some("admitted" | "dispatched" | "completed" | "failed" | "cancelled" | "outcome_unknown")), "external_invocation_state_check")?;
    check(matches!(r.cancel_requested, 0 | 1), "external_invocation_cancel_check")?;
    check(r.time_created >= 0 && r.time_updated >= r.time_created, "external_invocation_time_check")
}, tx, { let _ = tx; });

table!(ShellTable, Shell, "shell", {
    id: LosslessString, session_id: Option<LosslessString>, pid: i64, process_started: Option<LosslessString>,
    owner_pid: i64, owner_started: LosslessString, notice_pending: i64, time_created: i64, time_lost: Option<i64>, start_seq: i64
}, r, key(&r.id), &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, Ok::<_, Error>(()), tx, { let _ = tx; });

table!(ConsentTable, Consent, "telemetry_consent", {
    id: i64, enabled: i64, notice_version: i64, decided_at: i64
}, r, tuple_key(&[KeyPart::I64(r.id)]), &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, {
    check(r.id == 1, "telemetry_consent_single_row")
}, tx, {
    super::source_changed(tx, "telemetry_consent", Self::primary_key(r), false)?;
    crate::analytics::privacy_changed(tx, Vec::new(), false)?;
});

table!(MigrationTable, Migration, "data_migration", {
    name: LosslessString, time_completed: i64
}, r, key(&r.name), &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, Ok::<_, Error>(()), tx, { let _ = tx; });

table!(SequenceTable, Sequence, "resource_sequence", {
    name: LosslessString, high_water: i64
}, r, key(&r.name), &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, Ok::<_, Error>(()), tx, { let _ = tx; });

fn visible_nonempty(value: &LosslessString) -> bool {
    value.code_units().next().is_some_and(|unit| unit != 0)
}
fn sql_digest(value: &LosslessString) -> bool {
    let units: Vec<_> = value.code_units().take_while(|unit| *unit != 0).collect();
    units.len() == 64
        && units.iter().all(|unit| {
            (u16::from(b'0')..=u16::from(b'9')).contains(unit)
                || (u16::from(b'a')..=u16::from(b'f')).contains(unit)
        })
}
fn revision_parent(
    tx: &mut crate::Write<'_>,
    session: &LosslessString,
    revision: i64,
) -> Result<(), Error> {
    require::<crate::session::SessionTable>(tx, &key(session))?;
    require::<crate::session::RevisionTable>(
        tx,
        &tuple_key(&[KeyPart::String(session), KeyPart::I64(revision)]),
    )
}

table!(ContinuationGenerationTable, ContinuationGeneration, "session_provider_continuation_generation", {
    session_id: LosslessString, generation: i64, context_revision: i64, time_updated: i64
}, r, key(&r.session_id), &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, {
    check(r.generation >= 0, "session_provider_continuation_generation_counts_check")?;
    check(r.context_revision >= 0, "session_provider_continuation_generation_revision_check")?;
    check(r.time_updated >= 0, "session_provider_continuation_generation_time_check")
}, tx, { revision_parent(tx, &r.session_id, r.context_revision)?; });

table!(ContinuationTable, Continuation, "session_provider_continuation", {
    session_id: LosslessString, response_id: LosslessString, represented_through_message_id: Option<LosslessString>,
    represented_message_count: i64, context_revision: i64, continuation_generation: i64, provider: LosslessString,
    route_id: LosslessString, model_id: LosslessString, variant: Option<LosslessString>, connection_identity_digest: LosslessString,
    prompt_cache_key: LosslessString, instructions_digest: LosslessString, tools_digest: LosslessString, options_digest: LosslessString,
    volatile_context_digest: LosslessString, continuation_fingerprint: LosslessString, time_updated: i64
}, r, key(&r.session_id), &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, {
    check(visible_nonempty(&r.response_id), "session_provider_continuation_response_check")?;
    check((r.represented_message_count == 0 && r.represented_through_message_id.is_none()) || (r.represented_message_count > 0 && r.represented_through_message_id.as_ref().is_none_or(visible_nonempty)), "session_provider_continuation_boundary_check")?;
    check(r.represented_message_count >= 0 && r.context_revision >= 0 && r.continuation_generation >= 0, "session_provider_continuation_counts_check")?;
    check([&r.provider, &r.route_id, &r.model_id, &r.prompt_cache_key].into_iter().all(visible_nonempty) && r.variant.as_ref().is_none_or(visible_nonempty), "session_provider_continuation_identity_check")?;
    check([&r.connection_identity_digest, &r.instructions_digest, &r.tools_digest, &r.options_digest, &r.volatile_context_digest, &r.continuation_fingerprint].into_iter().all(sql_digest), "session_provider_continuation_digest_check")?;
    check(r.time_updated >= 0, "session_provider_continuation_time_check")
}, tx, { revision_parent(tx, &r.session_id, r.context_revision)?; });

table!(StateBlobTable, StateBlob, "session_provider_state_blob", {
    digest: LosslessString, provider: LosslessString, model_id: LosslessString, item_type: LosslessString,
    content: Document<domain::Json>, time_created: i64
}, r, key(&r.digest), &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, {
    check(sql_digest(&r.digest), "session_provider_state_blob_digest_check")?;
    check([&r.provider, &r.model_id, &r.item_type].into_iter().all(visible_nonempty), "session_provider_state_blob_identity_check")?;
    check(r.time_created >= 0, "session_provider_state_blob_time_check")
}, tx, { let _ = tx; });

table!(StateLinkTable, StateLink, "session_provider_state_link", {
    session_id: LosslessString, message_id: LosslessString, part_ordinal: i64, part_kind: LosslessString,
    provider: LosslessString, model_id: LosslessString, blob_digest: LosslessString, context_revision: i64, time_created: i64
}, r, tuple_key(&[KeyPart::String(&r.session_id), KeyPart::String(&r.message_id), KeyPart::I64(r.part_ordinal), KeyPart::String(&r.part_kind)]), &[
    IndexDefinition::secondary("session_provider_state_link_blob_idx"), IndexDefinition::secondary("session_provider_state_link_revision_idx")
], index, match index.name {
    "session_provider_state_link_blob_idx" => Ok(Some(key(&r.blob_digest))),
    "session_provider_state_link_revision_idx" => Ok(Some(tuple_key(&[KeyPart::String(&r.session_id), KeyPart::I64(r.context_revision)]))),
    _ => Err(Error::UnregisteredIndex)
}, {
    check(visible_nonempty(&r.message_id), "session_provider_state_link_message_check")?;
    check(r.part_ordinal >= 0, "session_provider_state_link_ordinal_check")?;
    check([&r.part_kind, &r.provider, &r.model_id].into_iter().all(visible_nonempty), "session_provider_state_link_identity_check")?;
    check(sql_digest(&r.blob_digest), "session_provider_state_link_blob_check")?;
    check(r.context_revision >= 0, "session_provider_state_link_revision_check")?;
    check(r.time_created >= 0, "session_provider_state_link_time_check")
}, tx, {
    revision_parent(tx, &r.session_id, r.context_revision)?;
    require::<StateBlobTable>(tx, &key(&r.blob_digest))?;
});

table!(DiagnosticRequestTable, DiagnosticRequest, "session_diagnostic_request", {
    id: LosslessString, session_id: LosslessString, request: i64, step: i64,
    assistant_message_id: Option<LosslessString>, model: Document<model::Ref>,
    timing: Option<Document<provider_request::Timing>>, cost: Option<f64>,
    invalidation: LosslessString, namespace: LosslessString
}, r, key(&r.id), &[
    IndexDefinition::unique("session_diagnostic_request_step_idx"),
    IndexDefinition::unique("session_diagnostic_request_assistant_idx"),
    IndexDefinition::unique("session_diagnostic_request_sample_idx"),
], index, match index.name {
    "session_diagnostic_request_step_idx" => Ok(Some(tuple_key(&[KeyPart::String(&r.session_id), KeyPart::I64(r.step), KeyPart::I64(r.request)]))),
    "session_diagnostic_request_assistant_idx" => Ok(r.assistant_message_id.as_ref().map(|assistant| tuple_key(&[KeyPart::String(&r.session_id), KeyPart::String(assistant), KeyPart::I64(r.request)]))),
    "session_diagnostic_request_sample_idx" => r.sample_key(),
    _ => Err(Error::UnregisteredIndex)
}, Ok::<_, Error>(()), tx, { let _ = tx; });

impl DiagnosticRequest {
    pub(crate) fn project(row: &Request) -> Self {
        let step = row.source.as_str() == Some("step");
        Self {
            id: row.id.clone(),
            session_id: row.session_id.clone(),
            request: row.request,
            step: i64::from(step),
            assistant_message_id: if step {
                row.assistant_message_id.clone()
            } else {
                None
            },
            model: row.model.clone(),
            timing: row.timing.clone(),
            cost: row.cost,
            invalidation: row.invalidation.clone(),
            namespace: LosslessString::from_utf16(
                row.prompt_cache_key.code_units().take(8).collect(),
            ),
        }
    }

    fn sample_key(&self) -> Result<Option<Vec<u8>>, Error> {
        let Some(timing) = self.timing.as_ref().filter(|_| self.step == 1) else {
            return Ok(None);
        };
        let timing = timing.domain()?;
        let measured = timing.generated_tokens.is_some_and(|n| n.get() > 0)
            && (timing
                .generation_duration_ns
                .is_some_and(|n| n.get() >= 1_000_000_000)
                || timing
                    .observed_generation_duration_ns
                    .is_some_and(|n| n.get() >= 1_000_000_000));
        let received = timing
            .received_output
            .is_some_and(|sample| sample.duration_ns.get() >= 1_000_000_000);
        if !measured && !received {
            return Ok(None);
        }
        let model = self.model.domain()?;
        Ok(Some(tuple_key(&[
            KeyPart::String(&self.session_id),
            KeyPart::String(&model.provider_id.0),
            KeyPart::String(&model.id),
            KeyPart::I64(self.request),
        ])))
    }
}

trait RequestCoverage: Clone {
    fn fields(&mut self) -> (&mut Document<token_usage::Info>, &mut Option<i64>);

    fn pack(&self) -> Result<Self, Error> {
        let mut record = self.clone();
        let (tokens, reported) = record.fields();
        if let Some(value) = *reported {
            let JsonValue::Object(mut object) = tokens.value().clone() else {
                return Err(Error::Incompatible("invalid usage tokens"));
            };
            check(matches!(value, 0 | 1), "cache_write_reported")?;
            let key = "$ycoding.cacheWriteReported.1".into();
            if object.insert(key, JsonValue::Bool(value == 1)).is_some() {
                return Err(Error::Incompatible("reserved usage token field"));
            }
            *tokens = Document::new(JsonValue::Object(object))?;
        }
        Ok(record)
    }

    fn unpack(&mut self) -> Result<(), Error> {
        let (tokens, reported) = self.fields();
        let key = "$ycoding.cacheWriteReported.1".into();
        if let JsonValue::Object(object) = tokens.value()
            && let Some(JsonValue::Bool(value)) = object.get(&key)
        {
            *reported = Some(i64::from(*value));
            let mut object = object.clone();
            object.remove(&key);
            *tokens = Document::new(JsonValue::Object(object))?;
        }
        Ok(())
    }
}

impl RequestCoverage for Request {
    fn fields(&mut self) -> (&mut Document<token_usage::Info>, &mut Option<i64>) {
        (&mut self.tokens, &mut self.cache_write_reported)
    }
}

impl RequestCoverage for UsageAnalyticsRequest {
    fn fields(&mut self) -> (&mut Document<token_usage::Info>, &mut Option<i64>) {
        (&mut self.tokens, &mut self.cache_write_reported)
    }
}

table!(versioned 4 write 3 with RequestCoverage, RequestTable, Request, "session_provider_request", {
    id: LosslessString, session_id: LosslessString, input_id: Option<LosslessString>, assistant_message_id: Option<LosslessString>,
    connection_identity_digest: Option<LosslessString>, source: LosslessString, agent: LosslessString, model: Document<model::Ref>,
    route_id: LosslessString, prompt_cache_key: LosslessString, system_digest: LosslessString, tool_digest: LosslessString,
    request: i64, attempts: i64, invalidation: LosslessString, continuation: LosslessString, cache_read_reported: Option<i64>,
    timing: Option<Document<provider_request::Timing>>, cost: Option<f64>, tokens: Document<token_usage::Info>, time_created: i64,
    usage_anchor: Option<Document<usage_anchor::Ref>>
}, { 2 => outcome: Option<LosslessString>, 3 => usage_reported: Option<i64>, 4 => cache_write_reported: Option<i64> }, r, key(&r.id), &[
    IndexDefinition::unique("session_provider_request_session_request_idx"), IndexDefinition::secondary("session_provider_request_session_source_idx")
], index, match index.name {
    "session_provider_request_session_request_idx" => Ok(Some(tuple_key(&[KeyPart::String(&r.session_id), KeyPart::I64(r.request)]))),
    "session_provider_request_session_source_idx" => Ok(Some(tuple_key(&[KeyPart::String(&r.session_id), KeyPart::String(&r.source)]))),
    _ => Err(Error::UnregisteredIndex)
}, {
    check(r.outcome.as_ref().is_none_or(|value| matches!(value.as_str(), Some("completed" | "failed" | "cancelled"))), "session_provider_request_outcome")?;
    check(r.usage_reported.is_none_or(|reported| reported == 1 || (reported == 0 && r.cost.is_none())), "session_provider_request_usage_reported")
}, tx, {
    require::<crate::session::SessionTable>(tx, &key(&r.session_id))?;
    super::source_changed(tx, "session_provider_request", Self::primary_key(r), false)?;
});

table!(versioned 4 write 3 with RequestCoverage, UsageAnalyticsRequestTable, UsageAnalyticsRequest, "usage_analytics_request", {
    id: LosslessString, session_id: LosslessString, project_id: LosslessString, directory: LosslessString,
    workspace_id: Option<LosslessString>, session_updated: i64, agent: LosslessString, source: LosslessString,
    model: Document<model::Ref>, usage_anchor: Option<Document<usage_anchor::Ref>>, task_path: Document<Vec<LosslessString>>,
    request: i64, attempts: i64, continuation: LosslessString, invalidation: LosslessString, prompt_cache_key: LosslessString,
    cache_read_reported: Option<i64>, tokens: Document<token_usage::Info>, cost: Option<f64>,
    timing: Option<Document<provider_request::Timing>>, time_created: i64
}, { 2 => outcome: Option<LosslessString>, 3 => usage_reported: Option<i64>, 4 => cache_write_reported: Option<i64> }, r, key(&r.id), &[IndexDefinition::secondary("usage_analytics_request_time_created_id_idx")], index, match index.name {
    "usage_analytics_request_time_created_id_idx" => Ok(Some(tuple_key(&[KeyPart::I64(r.time_created), KeyPart::String(&r.id)]))),
    _ => Err(Error::UnregisteredIndex)
}, {
    check(r.outcome.as_ref().is_none_or(|value| matches!(value.as_str(), Some("completed" | "failed" | "cancelled"))), "usage_analytics_request_outcome")?;
    check(r.usage_reported.is_none_or(|reported| reported == 1 || (reported == 0 && r.cost.is_none())), "usage_analytics_request_usage_reported")
}, tx, {
    super::source_changed(tx, "usage_analytics_request", Self::primary_key(r), false)?;
});

table!(UsageTable, Usage, "session_usage", {
    session_id: LosslessString, model_key: LosslessString, model: Document<model::Ref>, logical: i64, physical: i64,
    helpers: i64, continued: i64, fallback: i64, cost: Option<f64>, input: i64, output: i64, reasoning: i64, cache_read: i64, cache_write: i64
}, r, tuple_key(&[KeyPart::String(&r.session_id), KeyPart::String(&r.model_key)]), &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, Ok::<_, Error>(()), tx, {
    require::<crate::session::SessionTable>(tx, &key(&r.session_id))?;
    super::source_changed(tx, "session_usage", Self::primary_key(r), false)?;
});

table!(LatencyTable, Latency, "web_latency", {
    id: i64, received_at: i64, sample: Document<telemetry::Sample<LosslessString>>
}, r, tuple_key(&[KeyPart::I64(r.id)]), &[IndexDefinition::secondary("web_latency_received_at_idx")], index, match index.name {
    "web_latency_received_at_idx" => Ok(Some(tuple_key(&[KeyPart::I64(r.received_at)]))),
    _ => Err(Error::UnregisteredIndex)
}, Ok::<_, Error>(()), tx, {
    super::seed_latency_sequence(tx, r.id)?;
    super::source_changed(tx, "web_latency", Self::primary_key(r), false)?;
});

table!(ProviderQuotaSnapshotTable, ProviderQuotaSnapshot, "provider_quota_snapshot", {
    provider_id: LosslessString, account_key: LosslessString, source: LosslessString,
    profile: Option<LosslessString>, label: LosslessString, status: LosslessString,
    stability: LosslessString, updated_at: i64, message: Option<LosslessString>,
    windows: Document<Vec<provider_usage::Window>>
}, r, tuple_key(&[KeyPart::String(&r.provider_id), KeyPart::String(&r.account_key), KeyPart::String(&r.source)]), &[], index, {
    let _ = (index, r);
    Err(Error::UnregisteredIndex)
}, {
    check([&r.provider_id, &r.account_key, &r.source, &r.label, &r.status, &r.stability].into_iter().all(visible_nonempty), "provider_quota_snapshot_identity_check")?;
    check(r.profile.as_ref().is_none_or(|value| visible_nonempty(value) && !value.code_units().any(|unit| unit == u16::from(b'@'))), "provider_quota_snapshot_profile_check")?;
    check(r.updated_at >= 0, "provider_quota_snapshot_time_check")
}, tx, {
    super::source_changed(tx, "provider_quota_snapshot", Self::primary_key(r), false)?;
});

table!(ProviderQuotaSampleTable, ProviderQuotaSample, "provider_quota_sample", {
    account_key: LosslessString, provider_id: LosslessString, window_id: LosslessString,
    source: LosslessString, observed_at: i64, stability: LosslessString, unit: LosslessString,
    used: Option<f64>, limit: Option<f64>, remaining: Option<f64>, unlimited: Option<i64>,
    reset_at: Option<i64>, period_seconds: Option<i64>, group_name: Option<LosslessString>,
    label: LosslessString
}, r, tuple_key(&[KeyPart::String(&r.account_key), KeyPart::String(&r.provider_id), KeyPart::String(&r.window_id), KeyPart::String(&r.source), KeyPart::I64(r.observed_at)]), &[IndexDefinition::secondary("provider_quota_sample_observed_at_idx")], index, match index.name {
    "provider_quota_sample_observed_at_idx" => Ok(Some(tuple_key(&[KeyPart::I64(r.observed_at)]))),
    _ => Err(Error::UnregisteredIndex)
}, {
    check([&r.account_key, &r.provider_id, &r.window_id, &r.source, &r.stability, &r.unit, &r.label].into_iter().all(visible_nonempty), "provider_quota_sample_identity_check")?;
    check(r.observed_at >= 0, "provider_quota_sample_time_check")?;
    check(r.unlimited.is_none_or(|value| matches!(value, 0 | 1)), "provider_quota_sample_unlimited_check")?;
    check(r.reset_at.is_none_or(|value| value >= 0), "provider_quota_sample_reset_check")?;
    check(r.period_seconds.is_none_or(|value| value >= 0), "provider_quota_sample_period_check")?;
    check([r.used, r.limit, r.remaining].into_iter().all(|value| value.is_none_or(|number| number.is_finite() && number >= 0.0)), "provider_quota_sample_amount_check")
}, tx, {
    super::source_changed(tx, "provider_quota_sample", Self::primary_key(r), false)?;
});
