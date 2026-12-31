use crate::{
    DecodeError, DecodeErrorKind, DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString,
    ObjectDecoder, ObjectEncoder,
    schema::{Finite, NonNegativeInt},
    token_usage,
};

pub const MAX_ROWS: usize = 64;
pub const MAX_TREND: usize = 14;
pub const MAX_RECEIPT: usize = 1024;

crate::schema::record_type!(Arm {
    name: LosslessString => "name", observations: NonNegativeInt => "observations",
    attempted: NonNegativeInt => "attempted", exposed: NonNegativeInt => "exposed",
    unknown: NonNegativeInt => "unknown",
} {
    verified: NonNegativeInt => "verified", failed: NonNegativeInt => "failed",
    cancelled: NonNegativeInt => "cancelled", pending: NonNegativeInt => "pending",
    confirmed: NonNegativeInt => "confirmed", rejected: NonNegativeInt => "rejected",
    ambiguous: NonNegativeInt => "ambiguous", timed_out: NonNegativeInt => "timedOut",
    evicted: NonNegativeInt => "evicted", recurring: NonNegativeInt => "recurring",
    path_failures: NonNegativeInt => "pathFailures",
});

crate::schema::record_type!(Point {
    from: NonNegativeInt => "from", observations: NonNegativeInt => "observations",
} {
    failed: NonNegativeInt => "failed", physical: NonNegativeInt => "physical",
    known_cost: Finite => "knownCost",
});

crate::schema::record_type!(Row {
    id: LosslessString => "id", label: LosslessString => "label",
    coverage: LosslessString => "coverage", status: LosslessString => "status",
    basis: LosslessString => "basis", unit: LosslessString => "unit",
    receipt: LosslessString => "receipt", version: NonNegativeInt => "version",
} {
    observations: NonNegativeInt => "observations", eligible: NonNegativeInt => "eligible",
    assigned: NonNegativeInt => "assigned", attempted: NonNegativeInt => "attempted",
    exposed: NonNegativeInt => "exposed", verified: NonNegativeInt => "verified",
    failed: NonNegativeInt => "failed", cancelled: NonNegativeInt => "cancelled",
    pending: NonNegativeInt => "pending", unknown: NonNegativeInt => "unknown",
    logical: NonNegativeInt => "logical", physical: NonNegativeInt => "physical",
    reported: NonNegativeInt => "reported", priced: NonNegativeInt => "priced",
    fallback: NonNegativeInt => "fallback", overlap: NonNegativeInt => "overlap",
    context_tokens: NonNegativeInt => "contextTokens", latency_samples: NonNegativeInt => "latencySamples",
    p50_ms: NonNegativeInt => "p50Ms", p95_ms: NonNegativeInt => "p95Ms", p99_ms: NonNegativeInt => "p99Ms",
    known_cost: Finite => "knownCost", cost_per_verified: Finite => "costPerVerified",
    effect: Finite => "effect", lower: Finite => "lower", upper: Finite => "upper",
    reason: LosslessString => "reason", cost_basis: LosslessString => "costBasis",
    uncertainty: LosslessString => "uncertainty", provider_id: LosslessString => "providerID",
    model_id: LosslessString => "modelID", route: LosslessString => "route",
    build: LosslessString => "build", task_class: LosslessString => "taskClass",
    tokens: token_usage::Info => "tokens", arms: Vec<Arm> => "arms", trend: Vec<Point> => "trend",
    cache_read_tokens: Finite => "cacheReadTokens", cache_write_tokens: Finite => "cacheWriteTokens",
});

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub scope: LosslessString,
    pub status: LosslessString,
    pub collection: LosslessString,
    pub revision: LosslessString,
    pub as_of: NonNegativeInt,
    pub legacy: NonNegativeInt,
    pub unknown: NonNegativeInt,
    pub rows: Vec<Row>,
    pub from: Option<NonNegativeInt>,
    pub to: Option<NonNegativeInt>,
    pub dropped_samples: Option<NonNegativeInt>,
}

impl DomainDecode for Report {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        let object = ObjectDecoder::new(value, path)?;
        let error = |key: &str| {
            path.key(key)
                .error(DecodeErrorKind::Expected("bounded feature evidence"))
        };
        let JsonValue::Object(fields) = value else {
            return Err(error("rows"));
        };
        let Some(JsonValue::Array(items)) = fields.get(&"rows".into()) else {
            return Err(error("rows"));
        };
        if items.len() > MAX_ROWS {
            return Err(error("rows"));
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut rows = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let here = path.key("rows").index(index);
            if let JsonValue::Object(row) = item {
                for (key, field) in row.iter() {
                    let oversized = match field {
                        JsonValue::String(text) => {
                            text.len()
                                > if key.as_str() == Some("receipt") {
                                    MAX_RECEIPT
                                } else {
                                    256
                                }
                        }
                        JsonValue::Array(values) if key.as_str() == Some("arms") => {
                            values.len() > 2
                        }
                        JsonValue::Array(values) if key.as_str() == Some("trend") => {
                            values.len() > MAX_TREND
                        }
                        _ => false,
                    };
                    if oversized {
                        return Err(here
                            .key(key.clone())
                            .error(DecodeErrorKind::Expected("bounded evidence field")));
                    }
                }
            }
            let row = Row::decode_at(item, &here)?;
            if row.id.is_empty()
                || !ids.insert(row.id.clone())
                || row.version.get() == 0
                || row.cache_read_tokens.is_some_and(|read| {
                    read.get() < 0.0 || row.tokens.as_ref().is_some_and(|t| t.cache.read != read)
                })
                || row.cache_write_tokens.is_some_and(|write| {
                    write.get() < 0.0 || row.tokens.as_ref().is_some_and(|t| t.cache.write != write)
                })
                || row.known_cost.is_some_and(|value| value.get() < 0.0)
                || row.cost_per_verified.is_some_and(|value| {
                    value.get() < 0.0
                        || row.verified.is_none_or(|n| n.get() == 0)
                        || row.known_cost.is_none()
                })
                || row
                    .priced
                    .zip(row.reported)
                    .is_some_and(|(priced, reported)| priced > reported)
                || row
                    .reported
                    .zip(row.physical)
                    .is_some_and(|(reported, physical)| reported > physical)
                || row
                    .arms
                    .as_ref()
                    .is_some_and(|arms| arms.iter().any(|arm| arm.name.len() > 64))
                || row.trend.as_ref().is_some_and(|trend| {
                    trend.windows(2).any(|pair| pair[0].from >= pair[1].from)
                        || trend
                            .iter()
                            .any(|point| point.known_cost.is_some_and(|value| value.get() < 0.0))
                })
            {
                return Err(here.error(DecodeErrorKind::Expected("consistent feature evidence")));
            }
            rows.push(row);
        }
        let from = object.optional("from")?;
        let to = object.optional("to")?;
        if from.zip(to).is_some_and(|(a, b)| a > b) {
            return Err(error("to"));
        }
        let revision: LosslessString = object.field("revision")?;
        if revision.is_empty() || revision.len() > 256 {
            return Err(error("revision"));
        }
        Ok(Self {
            scope: object.tag("scope", &["backend"])?,
            status: object.tag(
                "status",
                &[
                    "no_observations",
                    "insufficient_evidence",
                    "disabled",
                    "unavailable",
                    "partial",
                    "legacy",
                    "unknown",
                    "uninstrumented",
                    "ineligible",
                    "unsupported",
                    "stale",
                    "measured",
                ],
            )?,
            collection: object.tag("collection", &["enabled", "disabled", "undecided"])?,
            revision,
            as_of: object.field("asOf")?,
            legacy: object.field("legacy")?,
            unknown: object.field("unknown")?,
            rows,
            from,
            to,
            dropped_samples: object.optional("droppedSamples")?,
        })
    }
}

impl DomainEncode for Report {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("scope", &self.scope)
            .field("status", &self.status)
            .field("collection", &self.collection)
            .field("revision", &self.revision)
            .field("asOf", &self.as_of)
            .field("legacy", &self.legacy)
            .field("unknown", &self.unknown)
            .field("rows", &self.rows)
            .optional("from", &self.from)
            .optional("to", &self.to)
            .optional("droppedSamples", &self.dropped_samples)
            .finish()
    }
}
