pub(crate) mod coverage;
mod recovery;
use crate::session::codec::Field;
use crate::{
    Decimal, Error, IndexDefinition, KeyPart, TableDeclaration, TableSpec, Write, analytics,
    resources, session, tuple_key,
};
pub(crate) use recovery::{Validation, rebuilding, recovering};
pub use recovery::{ValidationSubscription, on_validated};
use std::ops::Bound;
use ycoding_schema::{
    DomainEncode, LosslessString, model, provider_request, stringify_json, token_usage,
};

pub const COUNTS: &[&str] = &[
    "logical",
    "physical",
    "helpers",
    "continued",
    "fallback",
    "cache_reported",
    "priced",
    "unpriced",
    "completed",
    "failed",
    "cancelled",
    "first_samples",
    "total_samples",
    "generation_samples",
    "generation_provider",
    "generation_observed",
    "cost_nonnegative_requests",
    "usage_reported_requests",
    "cache_write_reported",
    "cache_aligned_requests",
];
pub const USAGE_REPORTED: usize = 17;
pub const AMOUNTS: &[&str] = &[
    "cost",
    "input",
    "output",
    "reasoning",
    "cache_read",
    "cache_write",
    "first_total",
    "total_total",
    "generation_tokens",
    "generation_ns",
    "cost_nonnegative",
    "cache_reported_input",
];

macro_rules! record {
    ($name:ident {$($field:ident: $ty:ty),* $(,)?}) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name { $(pub $field: $ty),* }
        impl Field for $name {
            fn encode(&self, bytes: &mut Vec<u8>) -> Result<(), Error> { $(Field::encode(&self.$field,bytes)?;)* Ok(()) }
            fn decode(input: &mut &[u8]) -> Result<Self, Error> { Ok(Self { $($field: <$ty as Field>::decode(input)?),* }) }
        }
    };
}
pub(crate) const CODEC_V2: u8 = 2;
pub const SESSION_TOTAL_SPAN: i64 = 0;
const SESSION_TOTALS: &str = "session_total";
const BACKFILL_FAMILIES: [&str; 3] = ["session", "backend", SESSION_TOTALS];
const TOTAL_SOURCE_SPAN: i64 = 900_000;
pub(crate) const CODEC_V3: u8 = 3;

macro_rules! table {
    ($table:ident, $row:ty, $name:literal, $key:expr) => {
        pub struct $table;
        impl TableSpec for $table {
            type Record = $row;
            const NAME: &'static str = $name;
            const INDEXES: &'static [IndexDefinition] = &[];
            fn primary_key(row: &$row) -> Vec<u8> {
                ($key)(row)
            }
            fn encode(row: &$row) -> Result<Vec<u8>, Error> {
                row.check()?;
                let mut body = Vec::new();
                row.encode(&mut body)?;
                crate::compression::encode_framed(CODEC_V3, &body)
            }
            fn decode(bytes: &[u8]) -> Result<$row, Error> {
                let (version, body) = crate::compression::decode_framed(bytes)
                    .map_err(|_| Error::Incompatible("prepared Usage codec"))?;
                if !matches!(version, CODEC_V2 | CODEC_V3) {
                    return Err(Error::Incompatible("prepared Usage codec"));
                }
                let mut slice: &[u8] = &body;
                let row = <$row as Field>::decode(&mut slice)?;
                if !slice.is_empty() {
                    return Err(Error::Incompatible("prepared Usage trailing bytes"));
                }
                row.check()?;
                Ok(row)
            }
            fn index_key(_: &IndexDefinition, _: &$row) -> Result<Option<Vec<u8>>, Error> {
                Err(Error::UnregisteredIndex)
            }
        }
    };
}
record!(Dimensions {
    session_id: LosslessString, project_id: LosslessString, directory: LosslessString,
    workspace_id: Option<LosslessString>, session_updated: i64, agent: LosslessString,
    source: LosslessString, model: session::Document<model::Ref>,
    anchor_session_id: Option<LosslessString>, anchor_input_id: Option<LosslessString>,
    input_key: Option<LosslessString>, task_path: Vec<LosslessString>
});
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub family: LosslessString,
    pub span: i64,
    pub bucket: i64,
    pub dimensions: Dimensions,
    pub counts: Vec<i64>,
    pub partial_cost_requests: i64,
    pub amounts: Vec<Decimal>,
    pub generation_rate: f64,
}

impl Field for Cell {
    fn encode(&self, bytes: &mut Vec<u8>) -> Result<(), Error> {
        Field::encode(&self.family, bytes)?;
        Field::encode(&self.span, bytes)?;
        Field::encode(&self.bucket, bytes)?;
        self.dimensions.encode(bytes)?;
        if self.counts.len() >= USAGE_REPORTED && self.amounts.len() == AMOUNTS.len() {
            let stored = self.counts.len().min(USAGE_REPORTED + 1);
            Field::encode(&(stored as i64), bytes)?;
            for count in &self.counts[..stored] {
                Field::encode(count, bytes)?;
            }
            Field::encode(&((AMOUNTS.len() - 1) as i64), bytes)?;
            for amount in &self.amounts[..AMOUNTS.len() - 1] {
                amount.encode(bytes)?;
            }
        } else {
            Field::encode(&self.counts, bytes)?;
            Field::encode(&self.amounts, bytes)?;
        }
        Field::encode(&self.generation_rate, bytes)
    }

    fn decode(input: &mut &[u8]) -> Result<Self, Error> {
        Ok(Self::decode_stored(input)?.normalize_coverage())
    }
}
record!(Leaf { family: LosslessString, source_id: LosslessString, span: i64, contribution: Cell, samples: Vec<Option<Decimal>>, generation_sample: Option<f64>, context: Decimal });
record!(Sample {
    cell: Cell,
    metric: i64,
    value: Option<Decimal>,
    generation_rate: Option<f64>,
    count: i64
});
record!(Unpriced { cell: Cell, context: Decimal, requests: i64, tokens: Vec<Decimal> });
record!(Backfill { family: LosslessString, after: Option<LosslessString>, complete: i64 });

impl Cell {
    fn decode_stored(input: &mut &[u8]) -> Result<Self, Error> {
        Ok(Self {
            family: LosslessString::decode(input)?,
            span: i64::decode(input)?,
            bucket: i64::decode(input)?,
            dimensions: Dimensions::decode(input)?,
            counts: Vec::decode(input)?,
            partial_cost_requests: 0,
            amounts: Vec::decode(input)?,
            generation_rate: f64::decode(input)?,
        })
    }
    fn normalize_coverage(mut self) -> Self {
        if (USAGE_REPORTED..COUNTS.len()).contains(&self.counts.len()) {
            self.counts.resize(COUNTS.len(), 0);
        }
        if self.amounts.len() == AMOUNTS.len() - 1 {
            self.amounts.push(Decimal::default());
        }
        self
    }

    fn check(&self) -> Result<(), Error> {
        let aligned = match self.span {
            SESSION_TOTAL_SPAN => self.family.as_str() == Some("session") && self.bucket == 0,
            1 | 60_000 | 900_000 => self.bucket.rem_euclid(self.span) == 0,
            _ => false,
        };
        if !matches!(self.family.as_str(), Some("session" | "backend"))
            || !aligned
            || self.counts.len() != COUNTS.len()
            || self.amounts.len() != AMOUNTS.len()
            || self.counts.iter().any(|value| *value < 0)
            || !self.generation_rate.is_finite()
            || self.generation_rate < 0.0
            || self.amounts[6..=10].iter().any(Decimal::is_negative)
            || self.counts[16] > self.counts[6]
            || !(0..=self.counts[7]).contains(&self.partial_cost_requests)
            || self.counts[USAGE_REPORTED] > self.counts[0]
            || (self.counts[16] == 0 && self.amounts[10] != Decimal::default())
        {
            return Err(Error::Incompatible("invalid prepared Usage cell"));
        }
        Ok(())
    }
    pub fn session_total(&self) -> Self {
        Self {
            family: self.family.clone(),
            span: SESSION_TOTAL_SPAN,
            bucket: 0,
            dimensions: Dimensions {
                session_id: self.dimensions.session_id.clone(),
                project_id: LosslessString::from(""),
                directory: LosslessString::from(""),
                workspace_id: None,
                session_updated: 0,
                agent: LosslessString::from(""),
                source: LosslessString::from(""),
                model: self.dimensions.model.clone(),
                anchor_session_id: None,
                anchor_input_id: None,
                input_key: None,
                task_path: vec![],
            },
            counts: self.counts.clone(),
            partial_cost_requests: self.partial_cost_requests,
            amounts: self.amounts.clone(),
            generation_rate: self.generation_rate,
        }
    }
    pub fn key(&self) -> Vec<u8> {
        let mut dimensions = Vec::new();
        self.dimensions
            .encode(&mut dimensions)
            .expect("bounded prepared Usage dimensions");
        let digest = crate::digest::Digest::of(&dimensions);
        tuple_key(&[
            KeyPart::String(&self.family),
            KeyPart::I64(self.span),
            KeyPart::I64(self.bucket),
            KeyPart::String(&self.dimensions.session_id),
            KeyPart::Bytes(&digest),
        ])
    }
    pub(crate) fn legacy_v2_key(&self) -> Vec<u8> {
        let mut dimensions = Vec::new();
        self.dimensions
            .encode(&mut dimensions)
            .expect("bounded prepared Usage dimensions");
        tuple_key(&[
            KeyPart::String(&self.family),
            KeyPart::I64(self.span),
            KeyPart::I64(self.bucket),
            KeyPart::Bytes(&dimensions),
        ])
    }
}
impl Leaf {
    fn check(&self) -> Result<(), Error> {
        self.contribution.check()?;
        if self.family != self.contribution.family
            || self.span != self.contribution.span
            || self.samples.len() != 2
            || self.samples.iter().flatten().any(Decimal::is_negative)
            || self
                .generation_sample
                .is_some_and(|value| !value.is_finite() || value < 0.0)
            || self.contribution.counts[0] != 1
            || self.contribution.counts[6].checked_add(self.contribution.counts[7]) != Some(1)
            || self.contribution.counts[16]
                != i64::from(
                    self.contribution.counts[6] == 1 && !self.contribution.amounts[0].is_negative(),
                )
            || self.contribution.amounts[10]
                != if self.contribution.counts[16] == 1 {
                    self.contribution.amounts[0].clone()
                } else {
                    Decimal::default()
                }
        {
            return Err(Error::Incompatible("invalid prepared Usage leaf"));
        }
        Ok(())
    }
}
impl Sample {
    pub fn cell_prefix(cell_key: &[u8]) -> Vec<u8> {
        cell_key.to_vec()
    }

    pub(crate) fn key_for_cell(&self, cell_key: &[u8]) -> Vec<u8> {
        let value = self.encoded_value();
        let suffix = tuple_key(&[KeyPart::I64(self.metric), KeyPart::Bytes(&value)]);
        let mut key = Vec::with_capacity(cell_key.len() + suffix.len());
        key.extend_from_slice(cell_key);
        key.extend_from_slice(&suffix);
        key
    }

    pub(crate) fn legacy_v2_key_for_cell(&self, cell_key: &[u8]) -> Vec<u8> {
        let value = self.encoded_value();
        tuple_key(&[
            KeyPart::Bytes(cell_key),
            KeyPart::I64(self.metric),
            KeyPart::Bytes(&value),
        ])
    }

    fn encoded_value(&self) -> Vec<u8> {
        self.value
            .as_ref()
            .map(|value| value.to_bytes().expect("validated sample decimal"))
            .unwrap_or_else(|| {
                self.generation_rate
                    .expect("validated generation sample")
                    .to_bits()
                    .to_be_bytes()
                    .to_vec()
            })
    }

    pub fn source_value(&self) -> Result<f64, Error> {
        match (&self.value, self.generation_rate) {
            (Some(value), None) => value.to_f64(),
            (None, Some(value)) => Ok(value),
            _ => Err(Error::Incompatible("invalid prepared Usage sample value")),
        }
    }
    fn check(&self) -> Result<(), Error> {
        self.cell.check()?;
        if !(0..3).contains(&self.metric)
            || match self.metric {
                0 | 1 => {
                    self.value.as_ref().is_none_or(Decimal::is_negative)
                        || self.generation_rate.is_some()
                }
                2 => {
                    self.value.is_some()
                        || self
                            .generation_rate
                            .is_none_or(|value| !value.is_finite() || value < 0.0)
                }
                _ => true,
            }
            || self.count < 1
        {
            return Err(Error::Incompatible("invalid prepared Usage histogram"));
        }
        Ok(())
    }
}
impl Unpriced {
    pub(crate) fn key_for_cell(&self, cell_key: &[u8]) -> Vec<u8> {
        let suffix = tuple_key(&[KeyPart::Bytes(
            &self
                .context
                .to_bytes()
                .expect("validated price context decimal"),
        )]);
        let mut key = Vec::with_capacity(cell_key.len() + suffix.len());
        key.extend_from_slice(cell_key);
        key.extend_from_slice(&suffix);
        if self.usage_reported() {
            key.push(1);
        }
        key
    }

    pub fn usage_reported(&self) -> bool {
        self.cell.counts[USAGE_REPORTED] == 1
    }

    pub(crate) fn legacy_v2_key(&self) -> Vec<u8> {
        tuple_key(&[
            KeyPart::Bytes(&self.cell.legacy_v2_key()),
            KeyPart::Bytes(
                &self
                    .context
                    .to_bytes()
                    .expect("validated price context decimal"),
            ),
        ])
    }

    fn check(&self) -> Result<(), Error> {
        self.cell.check()?;
        if self.requests < 1 || self.tokens.len() != 5 {
            return Err(Error::Incompatible("invalid prepared Usage price context"));
        }
        Ok(())
    }
}
impl Backfill {
    fn check(&self) -> Result<(), Error> {
        if !matches!(
            self.family.as_str(),
            Some("session" | "backend" | SESSION_TOTALS)
        ) || ![0, 1].contains(&self.complete)
        {
            return Err(Error::Incompatible("invalid prepared Usage readiness"));
        }
        Ok(())
    }
}
table!(CellTable, Cell, "usage_cell", |row: &Cell| row.key());
table!(LeafTable, Leaf, "usage_cell_leaf", |row: &Leaf| leaf_key(
    &row.family,
    &row.source_id,
    row.span
));
table!(SampleTable, Sample, "usage_cell_sample", |row: &Sample| {
    row.key_for_cell(&row.cell.key())
});
table!(
    UnpricedTable,
    Unpriced,
    "usage_cell_unpriced",
    |row: &Unpriced| row.key_for_cell(&row.cell.key())
);
table!(
    BackfillTable,
    Backfill,
    "usage_cell_backfill",
    |row: &Backfill| tuple_key(&[KeyPart::String(&row.family)])
);
pub const TABLES: &[TableDeclaration] = &[
    TableDeclaration::of::<CellTable>(),
    TableDeclaration::of::<LeafTable>(),
    TableDeclaration::of::<SampleTable>(),
    TableDeclaration::of::<UnpricedTable>(),
    TableDeclaration::of::<BackfillTable>(),
];

fn decode_lowercase_hex(source: &LosslessString) -> Option<Vec<u8>> {
    let hex = source.as_str()?;
    let bytes = hex.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = match pair[0] {
            b'0'..=b'9' => pair[0] - b'0',
            b'a'..=b'f' => pair[0] - b'a' + 10,
            _ => return None,
        };
        let lo = match pair[1] {
            b'0'..=b'9' => pair[1] - b'0',
            b'a'..=b'f' => pair[1] - b'a' + 10,
            _ => return None,
        };
        out.push((hi << 4) | lo);
    }
    Some(out)
}

pub(crate) fn leaf_key(family: &LosslessString, source: &LosslessString, span: i64) -> Vec<u8> {
    if let Some(raw) = decode_lowercase_hex(source) {
        tuple_key(&[
            KeyPart::String(family),
            KeyPart::Bytes(&raw),
            KeyPart::I64(span),
        ])
    } else {
        legacy_v2_leaf_key(family, source, span)
    }
}

pub(crate) fn legacy_v2_leaf_key(
    family: &LosslessString,
    source: &LosslessString,
    span: i64,
) -> Vec<u8> {
    tuple_key(&[
        KeyPart::String(family),
        KeyPart::String(source),
        KeyPart::I64(span),
    ])
}
fn source_id(key: &[u8]) -> LosslessString {
    key.iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        .into()
}

struct Projection {
    time: i64,
    dimensions: Dimensions,
    counts: Vec<i64>,
    partial_cost_requests: i64,
    amounts: Vec<Decimal>,
    generation_rate: f64,
    samples: Vec<Option<Decimal>>,
    context: Decimal,
}
struct Measures<'a> {
    attempts: i64,
    source: &'a LosslessString,
    continuation: &'a LosslessString,
    cache_read_reported: Option<i64>,
    cache_write_reported: Option<i64>,
    usage_reported: Option<i64>,
    cost: Option<f64>,
    tokens: &'a session::Document<token_usage::Info>,
    timing: Option<&'a session::Document<provider_request::Timing>>,
    outcome: Option<&'a LosslessString>,
    time_created: i64,
}
fn projection(request: Measures<'_>, dimensions: Dimensions) -> Result<Projection, Error> {
    let tokens = request.tokens.domain()?;
    let timing = request
        .timing
        .as_ref()
        .map(|value| value.domain())
        .transpose()?;
    let first = timing
        .as_ref()
        .and_then(|value| value.first_output_ms.map(|value| value.get() as f64));
    let total = timing
        .as_ref()
        .and_then(|value| value.total_ms.map(|value| value.get() as f64));
    let generation = timing.as_ref().and_then(|value| {
        let tokens = value.generated_tokens?.get();
        let provider = value.generation_duration_ns.map(|value| value.get());
        let (duration, provider) = match provider {
            Some(duration) if duration >= 1_000_000_000 => (duration, true),
            Some(0) => return None,
            _ => (
                value
                    .observed_generation_duration_ns
                    .map(|value| value.get())
                    .filter(|value| *value >= 1_000_000_000)?,
                false,
            ),
        };
        (tokens > 0).then_some((tokens as f64, duration as f64, provider))
    });
    let rate = generation.map(|(tokens, duration, _)| tokens / (duration / 1_000_000_000.0));
    let eligible = request.cache_read_reported == Some(1) && request.usage_reported != Some(0);
    let aligned = eligible
        || (request.cache_read_reported == Some(0)
            && request.usage_reported == Some(1)
            && tokens.cache.read.get() == 0.0);
    let counts = vec![
        1,
        request.attempts,
        i64::from(request.source.as_str() != Some("step")),
        i64::from(request.continuation.as_str() == Some("continued")),
        i64::from(request.continuation.as_str() == Some("fallback")),
        i64::from(request.cache_read_reported == Some(1)),
        i64::from(request.cost.is_some()),
        i64::from(request.cost.is_none()),
        i64::from(request.outcome.and_then(LosslessString::as_str) == Some("completed")),
        i64::from(request.outcome.and_then(LosslessString::as_str) == Some("failed")),
        i64::from(request.outcome.and_then(LosslessString::as_str) == Some("cancelled")),
        i64::from(first.is_some()),
        i64::from(total.is_some()),
        i64::from(rate.is_some()),
        i64::from(generation.is_some_and(|(_, _, provider)| provider)),
        i64::from(generation.is_some_and(|(_, _, provider)| !provider)),
        i64::from(
            request
                .cost
                .is_some_and(|cost| cost.is_finite() && cost >= 0.0),
        ),
        i64::from(request.usage_reported == Some(1)),
        i64::from(request.cache_write_reported == Some(1)),
        i64::from(aligned),
    ];
    let known_cost = request.cost.or_else(|| {
        request
            .tokens
            .measurement()
            .and_then(|measurement| measurement.known_cost)
    });
    let amounts = vec![
        known_cost.unwrap_or(0.0),
        tokens.input.get(),
        tokens.output.get(),
        tokens.reasoning.get(),
        tokens.cache.read.get(),
        tokens.cache.write.get(),
        first.unwrap_or(0.0),
        total.unwrap_or(0.0),
        generation.map_or(0.0, |(tokens, _, _)| tokens),
        generation.map_or(0.0, |(_, duration, _)| duration),
        request
            .cost
            .filter(|cost| cost.is_finite() && *cost >= 0.0)
            .unwrap_or(0.0),
        0.0,
    ];
    if counts.iter().any(|value| *value < 0) || amounts.iter().any(|value| !value.is_finite()) {
        return Err(Error::Rejected("invalid prepared Usage contribution"));
    }
    let mut amounts = amounts
        .into_iter()
        .map(Decimal::from_f64)
        .collect::<Result<Vec<_>, _>>()?;
    let context = amounts[1]
        .checked_add(&amounts[4])?
        .checked_add(&amounts[5])?;
    if eligible {
        amounts[11] = context.clone();
    }
    Ok(Projection {
        time: request.time_created,
        dimensions,
        counts,
        partial_cost_requests: i64::from(request.cost.is_none() && known_cost.is_some()),
        amounts,
        generation_rate: rate.unwrap_or(0.0),
        samples: vec![
            first.map(Decimal::from_f64).transpose()?,
            total.map(Decimal::from_f64).transpose()?,
        ],
        context,
    })
}
fn left_out() -> Option<Option<Projection>> {
    tracing::warn!(
        reason = "a stored record cannot be read",
        "usage record left out of the totals; it is kept unchanged"
    );
    None
}

fn request_id(key: &[u8]) -> Result<LosslessString, Error> {
    let mut escaped = key
        .strip_prefix(&[4])
        .and_then(|key| key.strip_suffix(&[0, 0]))
        .ok_or(Error::Incompatible("invalid usage request key"))?
        .iter();
    let mut bytes = Vec::new();
    while let Some(&byte) = escaped.next() {
        bytes.push(byte);
        if byte == 0 {
            escaped.next();
        }
    }
    let (units, _) = bytes.as_chunks::<2>();
    Ok(LosslessString::from_utf16(
        units.iter().map(|unit| u16::from_be_bytes(*unit)).collect(),
    ))
}

fn request_projection(tx: &mut Write<'_>, key: &[u8]) -> Result<Option<Option<Projection>>, Error> {
    let row = match tx.get_each::<resources::RequestTable>(key)? {
        Some(Ok(row)) => row,
        Some(Err(_)) => return Ok(left_out()),
        None => return Ok(Some(None)),
    };
    let parent = match tx
        .get_each::<session::SessionTable>(&tuple_key(&[KeyPart::String(&row.session_id)]))?
    {
        Some(Ok(parent)) => parent,
        Some(Err(_)) => return Ok(left_out()),
        None => return Err(Error::Rejected("prepared Usage Session is missing")),
    };
    let anchor = row
        .usage_anchor
        .as_ref()
        .map(|value| value.domain())
        .transpose()?;
    let dimensions = Dimensions {
        session_id: row.session_id.clone(),
        project_id: parent.project_id,
        directory: parent.directory,
        workspace_id: parent.workspace_id,
        session_updated: parent.time_updated,
        agent: row.agent.clone(),
        source: row.source.clone(),
        model: row.model.clone(),
        anchor_session_id: anchor
            .as_ref()
            .map(|value| value.session_id.as_lossless().clone()),
        anchor_input_id: anchor
            .as_ref()
            .map(|value| value.input_id.as_lossless().clone()),
        input_key: row.input_id.as_ref().map(|id| {
            stringify_json(&ycoding_schema::JsonValue::Array(vec![
                DomainEncode::encode(&row.session_id),
                DomainEncode::encode(id),
            ]))
            .into()
        }),
        task_path: vec![],
    };
    projection(
        Measures {
            attempts: row.attempts,
            source: &row.source,
            continuation: &row.continuation,
            cache_read_reported: row.cache_read_reported,
            cache_write_reported: row.cache_write_reported,
            usage_reported: row.usage_reported,
            cost: row.cost,
            tokens: &row.tokens,
            timing: row.timing.as_ref(),
            outcome: row.outcome.as_ref(),
            time_created: row.time_created,
        },
        dimensions,
    )
    .map(|projection| Some(Some(projection)))
}
fn fact_projection(tx: &mut Write<'_>, key: &[u8]) -> Result<Option<Option<Projection>>, Error> {
    let row = match tx.get_each::<resources::UsageAnalyticsRequestTable>(key)? {
        Some(Ok(row)) => row,
        Some(Err(_)) => return Ok(left_out()),
        None => return Ok(Some(None)),
    };
    let anchor = row
        .usage_anchor
        .as_ref()
        .map(|value| value.domain())
        .transpose()?;
    let dimensions = Dimensions {
        session_id: row.session_id.clone(),
        project_id: row.project_id,
        directory: row.directory,
        workspace_id: row.workspace_id,
        session_updated: row.session_updated,
        agent: row.agent.clone(),
        source: row.source.clone(),
        model: row.model.clone(),
        anchor_session_id: anchor
            .as_ref()
            .map(|value| value.session_id.as_lossless().clone()),
        anchor_input_id: anchor
            .as_ref()
            .map(|value| value.input_id.as_lossless().clone()),
        input_key: None,
        task_path: row.task_path.domain()?,
    };
    projection(
        Measures {
            attempts: row.attempts,
            source: &row.source,
            continuation: &row.continuation,
            cache_read_reported: row.cache_read_reported,
            cache_write_reported: row.cache_write_reported,
            usage_reported: row.usage_reported,
            cost: row.cost,
            tokens: &row.tokens,
            timing: row.timing.as_ref(),
            outcome: row.outcome.as_ref(),
            time_created: row.time_created,
        },
        dimensions,
    )
    .map(|projection| Some(Some(projection)))
}
fn put<T: TableSpec>(tx: &mut Write<'_>, row: &T::Record) -> Result<(), Error> {
    tx.put::<T>(row)?;
    analytics::record(
        tx,
        analytics::Change {
            source: T::NAME,
            identity: T::primary_key(row),
            delete: false,
        },
    )?;
    Ok(())
}
fn delete<T: TableSpec>(tx: &mut Write<'_>, key: &[u8]) -> Result<(), Error> {
    if tx.delete::<T>(key)? {
        analytics::record(
            tx,
            analytics::Change {
                source: T::NAME,
                identity: key.to_vec(),
                delete: false,
            },
        )?;
    }
    Ok(())
}
fn count(left: i64, right: i64, sign: i64) -> Result<i64, Error> {
    let value = if sign > 0 {
        left.checked_add(right)
    } else {
        left.checked_sub(right)
    }
    .ok_or(Error::Rejected("prepared Usage counter overflow"))?;
    if value < 0 {
        return Err(Error::Incompatible("negative prepared Usage counter"));
    }
    Ok(value)
}
fn accumulate(tx: &mut Write<'_>, contribution: &Cell, sign: i64) -> Result<(), Error> {
    let key = contribution.key();
    let mut cell = tx.get::<CellTable>(&key)?.unwrap_or_else(|| Cell {
        counts: vec![0; COUNTS.len()],
        partial_cost_requests: 0,
        amounts: vec![Decimal::default(); AMOUNTS.len()],
        generation_rate: 0.0,
        ..contribution.clone()
    });
    if cell.counts.len() != COUNTS.len()
        || cell.amounts.len() != AMOUNTS.len()
        || contribution.counts.len() != COUNTS.len()
        || contribution.amounts.len() != AMOUNTS.len()
    {
        return Err(Error::Incompatible("prepared Usage shape"));
    }
    for (left, right) in cell.counts.iter_mut().zip(&contribution.counts) {
        *left = count(*left, *right, sign)?;
    }
    cell.partial_cost_requests = count(
        cell.partial_cost_requests,
        contribution.partial_cost_requests,
        sign,
    )?;
    for (left, right) in cell.amounts.iter_mut().zip(&contribution.amounts) {
        *left = if sign > 0 {
            left.checked_add(right)?
        } else {
            left.checked_sub(right)?
        };
    }
    cell.generation_rate = if sign > 0 {
        cell.generation_rate + contribution.generation_rate
    } else {
        (cell.generation_rate - contribution.generation_rate).max(0.0)
    };
    if !cell.generation_rate.is_finite() {
        return Err(Error::Rejected("prepared Usage rate overflow"));
    }
    if cell.counts[0] == 0 {
        delete::<CellTable>(tx, &key)
    } else {
        put::<CellTable>(tx, &cell)
    }
}
fn apply(tx: &mut Write<'_>, leaf: &Leaf, sign: i64) -> Result<(), Error> {
    if leaf.samples.len() != 2 {
        return Err(Error::Incompatible("prepared Usage shape"));
    }
    accumulate(tx, &leaf.contribution, sign)?;
    if leaf.family.as_str() == Some("session")
        && leaf.span == TOTAL_SOURCE_SPAN
        && totals_cover(tx, &LeafTable::primary_key(leaf))?
    {
        accumulate(tx, &leaf.contribution.session_total(), sign)?;
    }
    for metric in 0..3 {
        let value = leaf.samples.get(metric).cloned().flatten();
        let generation_rate = (metric == 2).then_some(leaf.generation_sample).flatten();
        if value.is_none() && generation_rate.is_none() {
            continue;
        }
        let mut sample = Sample {
            cell: leaf.contribution.clone(),
            metric: metric as i64,
            value,
            generation_rate,
            count: 0,
        };
        let key = SampleTable::primary_key(&sample);
        sample.count = count(
            tx.get::<SampleTable>(&key)?.map_or(0, |row| row.count),
            1,
            sign,
        )?;
        if sample.count == 0 {
            delete::<SampleTable>(tx, &key)?;
        } else {
            put::<SampleTable>(tx, &sample)?;
        }
    }
    if leaf.contribution.counts[7] > 0
        && leaf.contribution.counts[1] > 0
        && leaf.contribution.partial_cost_requests == 0
    {
        let mut row = Unpriced {
            cell: leaf.contribution.clone(),
            context: leaf.context.clone(),
            requests: 0,
            tokens: vec![Decimal::default(); 5],
        };
        let key = UnpricedTable::primary_key(&row);
        if let Some(old) = tx.get::<UnpricedTable>(&key)? {
            row = old;
        }
        if row.tokens.len() != 5 {
            return Err(Error::Incompatible("prepared Usage price context"));
        }
        row.requests = count(row.requests, 1, sign)?;
        for (left, right) in row.tokens.iter_mut().zip(&leaf.contribution.amounts[1..6]) {
            *left = if sign > 0 {
                left.checked_add(right)?
            } else {
                left.checked_sub(right)?
            };
        }
        if row.requests == 0 {
            delete::<UnpricedTable>(tx, &key)?;
        } else {
            row.cell.counts[11..13].fill(0);
            row.cell.amounts[6..8].fill(Decimal::default());
            put::<UnpricedTable>(tx, &row)?;
        }
    }
    Ok(())
}
fn update(
    tx: &mut Write<'_>,
    family: &str,
    id: &LosslessString,
    projection: Option<Projection>,
    missing_only: bool,
) -> Result<(), Error> {
    let family = LosslessString::from(family);
    for span in [1, 60_000, 900_000] {
        let key = leaf_key(&family, id, span);
        if let Some(old) = tx.get::<LeafTable>(&key)? {
            if missing_only {
                continue;
            }
            apply(tx, &old, -1)?;
            delete::<LeafTable>(tx, &key)?;
        }
        if let Some(projection) = &projection {
            let leaf = Leaf {
                family: family.clone(),
                source_id: id.clone(),
                span,
                contribution: Cell {
                    family: family.clone(),
                    span,
                    bucket: projection
                        .time
                        .div_euclid(span)
                        .checked_mul(span)
                        .ok_or(Error::Rejected("usage bucket out of range"))?,
                    dimensions: projection.dimensions.clone(),
                    counts: projection.counts.clone(),
                    partial_cost_requests: projection.partial_cost_requests,
                    amounts: projection.amounts.clone(),
                    generation_rate: projection.generation_rate,
                },
                samples: projection.samples.clone(),
                generation_sample: (projection.counts[13] > 0)
                    .then_some(projection.generation_rate),
                context: projection.context.clone(),
            };
            apply(tx, &leaf, 1)?;
            put::<LeafTable>(tx, &leaf)?;
        }
    }
    Ok(())
}
pub(crate) fn apply_fact(
    tx: &mut Write<'_>,
    table: &str,
    key: &[u8],
    deleted: bool,
    missing_only: bool,
) -> Result<(), Error> {
    if !tx.registered::<LeafTable>() {
        return Ok(());
    }
    let (family, projection) = match table {
        resources::RequestTable::NAME => (
            "session",
            if deleted {
                Some(None)
            } else {
                request_projection(tx, key)?
            },
        ),
        resources::UsageAnalyticsRequestTable::NAME => (
            "backend",
            if deleted {
                Some(None)
            } else {
                fact_projection(tx, key)?
            },
        ),
        _ => return Ok(()),
    };
    let Some(projection) = projection else {
        return Ok(());
    };
    update(tx, family, &source_id(key), projection, missing_only)
}
pub const CONSUMER: &str = "usage_cells";
const BATCH: usize = 64;
const BACKFILL_REQUESTS: usize = 128;

pub fn consume(client: &crate::Client) -> Result<analytics::facts::Consumed, Error> {
    match client.usage_validation().step(client)? {
        recovery::Step::Pending => {
            return Ok(analytics::facts::Consumed {
                position: position(&client.snapshot()?)?,
                changed: false,
            });
        }
        recovery::Step::Replayed(consumed) => return Ok(consumed),
        recovery::Step::Ready => {}
    }
    {
        let snapshot = client.snapshot()?;
        let position = position(&snapshot)?;
        if position.cursor == position.high_water && !recovering(&snapshot)? {
            return Ok(analytics::facts::Consumed {
                position,
                changed: false,
            });
        }
    }
    let result = client
        .submit_background(|tx| {
            if recovery::clearing(tx)? {
                return Ok(None);
            }
            analytics::facts::consume_tx(tx, CONSUMER, BATCH, project_fact).map(Some)
        })?
        .wait()?;
    match result {
        Some(result) => Ok(result),
        None => Ok(analytics::facts::Consumed {
            position: position(&client.snapshot()?)?,
            changed: true,
        }),
    }
}

fn project_fact(tx: &mut Write<'_>, fact: &analytics::facts::Fact) -> Result<bool, Error> {
    let kind = match fact.kind.as_str() {
        Some(
            kind @ (resources::RequestTable::NAME | resources::UsageAnalyticsRequestTable::NAME),
        ) => kind,
        _ => return Ok(false),
    };
    apply_fact(
        tx,
        kind,
        &fact.identity,
        fact.change != analytics::facts::Change::Put,
        false,
    )?;
    Ok(true)
}

pub fn position(snapshot: &crate::Snapshot) -> Result<analytics::facts::Position, Error> {
    analytics::facts::position(snapshot, CONSUMER)
}

fn totals_cover(tx: &mut Write<'_>, leaf: &[u8]) -> Result<bool, Error> {
    let Some(state) =
        tx.get::<BackfillTable>(&tuple_key(&[KeyPart::String(&SESSION_TOTALS.into())]))?
    else {
        return Ok(false);
    };
    if state.complete == 1 {
        return Ok(true);
    }
    Ok(state
        .after
        .as_ref()
        .and_then(decode_lowercase_hex)
        .is_some_and(|after| leaf <= after.as_slice()))
}

fn prefix_end(prefix: &[u8]) -> Vec<u8> {
    let mut end = prefix.to_vec();
    while let Some(last) = end.pop() {
        if last < u8::MAX {
            end.push(last + 1);
            break;
        }
    }
    end
}

fn backfill_totals(tx: &mut Write<'_>, state: &mut Backfill) -> Result<(), Error> {
    const LEAVES: usize = BACKFILL_REQUESTS * 3;
    let prefix = tuple_key(&[KeyPart::String(&"session".into())]);
    let end = prefix_end(&prefix);
    let after = state
        .after
        .as_ref()
        .map(|after| {
            decode_lowercase_hex(after)
                .ok_or(Error::Incompatible("invalid prepared Usage readiness"))
        })
        .transpose()?;
    let leaves = tx.scan_each::<LeafTable>(
        after
            .as_deref()
            .map_or(Bound::Included(prefix.as_slice()), Bound::Excluded),
        Bound::Excluded(&end),
        LEAVES,
    )?;
    for (_, leaf) in &leaves {
        match leaf {
            Ok(leaf) if leaf.span == TOTAL_SOURCE_SPAN => {
                accumulate(tx, &leaf.contribution.session_total(), 1)?;
            }
            Ok(_) => {}
            Err(_) => {
                left_out();
            }
        }
    }
    if let Some((key, _)) = leaves.last() {
        state.after = Some(source_id(key));
    }
    state.complete = i64::from(leaves.len() < LEAVES);
    Ok(())
}

pub fn session_totals(
    snapshot: &crate::Snapshot,
    session: &LosslessString,
) -> Result<Vec<Cell>, Error> {
    let bucket = tuple_key(&[
        KeyPart::String(&"session".into()),
        KeyPart::I64(SESSION_TOTAL_SPAN),
        KeyPart::I64(0),
    ]);
    let prefix = analytics::session_cell_prefix(&bucket, session)?;
    let end = prefix_end(&prefix);
    let mut cells = Vec::new();
    loop {
        let after = cells.last().map(CellTable::primary_key);
        let page = snapshot.scan::<CellTable>(
            after
                .as_deref()
                .map_or(Bound::Included(prefix.as_slice()), Bound::Excluded),
            Bound::Excluded(&end),
            BATCH,
        )?;
        let complete = page.len() < BATCH;
        cells.extend(page);
        if complete {
            return Ok(cells);
        }
    }
}

pub fn ready(snapshot: &crate::Snapshot) -> Result<bool, Error> {
    if !snapshot.usage_validated
        || recovering(snapshot)?
        || analytics::facts::behind_floor(snapshot, CONSUMER)?
    {
        return Ok(false);
    }
    for family in BACKFILL_FAMILIES {
        if !snapshot
            .get::<BackfillTable>(&tuple_key(&[KeyPart::String(&family.into())]))?
            .is_some_and(|row| row.complete == 1)
        {
            return Ok(false);
        }
    }
    Ok(true)
}
pub fn maintain(client: &crate::Client) -> Result<bool, Error> {
    if !matches!(
        client.usage_validation().step(client)?,
        recovery::Step::Ready
    ) {
        return Ok(false);
    }
    let complete = {
        let snapshot = client.snapshot()?;
        ready(&snapshot)?
    };
    if complete {
        return Ok(true);
    }
    client
        .submit_background(|tx| {
            if recovery::clearing(tx)? {
                return Ok(false);
            }
            for family in BACKFILL_FAMILIES {
                let name = LosslessString::from(family);
                let key = tuple_key(&[KeyPart::String(&name)]);
                let mut state = tx.get::<BackfillTable>(&key)?.unwrap_or(Backfill {
                    family: name,
                    after: None,
                    complete: 0,
                });
                if state.complete == 1 {
                    continue;
                }
                if family == SESSION_TOTALS {
                    backfill_totals(tx, &mut state)?;
                    put::<BackfillTable>(tx, &state)?;
                    return if state.complete == 1 {
                        recovery::finish(tx)
                    } else {
                        Ok(false)
                    };
                }
                let after = state
                    .after
                    .as_ref()
                    .map(|id| tuple_key(&[KeyPart::String(id)]));
                let lower = after.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
                let keys = if family == "session" {
                    tx.scan_each::<resources::RequestTable>(
                        lower,
                        Bound::Unbounded,
                        BACKFILL_REQUESTS,
                    )?
                    .into_iter()
                    .map(|(key, _)| key)
                    .collect::<Vec<_>>()
                } else {
                    tx.scan_each::<resources::UsageAnalyticsRequestTable>(
                        lower,
                        Bound::Unbounded,
                        BACKFILL_REQUESTS,
                    )?
                    .into_iter()
                    .map(|(key, _)| key)
                    .collect::<Vec<_>>()
                };
                for primary in &keys {
                    let projection = if family == "session" {
                        request_projection(tx, primary)?
                    } else {
                        fact_projection(tx, primary)?
                    };
                    if let Some(projection) = projection {
                        update(tx, family, &source_id(primary), projection, true)?;
                    }
                }
                if let Some(key) = keys.last() {
                    state.after = Some(request_id(key)?);
                }
                state.complete = i64::from(keys.len() < BACKFILL_REQUESTS);
                put::<BackfillTable>(tx, &state)?;
                if family == "backend" && state.complete == 1 {
                    continue;
                }
                return Ok(false);
            }
            recovery::finish(tx)
        })?
        .wait()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Cut;

    impl TableSpec for Cut {
        type Record = resources::Request;
        const NAME: &'static str = resources::RequestTable::NAME;
        const INDEXES: &'static [IndexDefinition] = resources::RequestTable::INDEXES;
        fn primary_key(row: &resources::Request) -> Vec<u8> {
            resources::RequestTable::primary_key(row)
        }
        fn encode(row: &resources::Request) -> Result<Vec<u8>, Error> {
            let mut bytes = resources::RequestTable::encode(row)?;
            bytes.truncate(bytes.len() / 2);
            Ok(bytes)
        }
        fn decode(bytes: &[u8]) -> Result<resources::Request, Error> {
            resources::RequestTable::decode(bytes)
        }
        fn index_key(
            index: &IndexDefinition,
            row: &resources::Request,
        ) -> Result<Option<Vec<u8>>, Error> {
            resources::RequestTable::index_key(index, row)
        }
    }

    struct CutBytes;

    impl TableSpec for CutBytes {
        type Record = Vec<u8>;
        const NAME: &'static str = resources::RequestTable::NAME;
        const INDEXES: &'static [IndexDefinition] = resources::RequestTable::INDEXES;
        fn primary_key(_: &Vec<u8>) -> Vec<u8> {
            tuple_key(&[KeyPart::String(&"request_b".into())])
        }
        fn encode(bytes: &Vec<u8>) -> Result<Vec<u8>, Error> {
            Ok(bytes.clone())
        }
        fn decode(bytes: &[u8]) -> Result<Vec<u8>, Error> {
            Ok(bytes.to_vec())
        }
        fn index_key(_: &IndexDefinition, _: &Vec<u8>) -> Result<Option<Vec<u8>>, Error> {
            Err(Error::UnregisteredIndex)
        }
    }

    fn request(id: &str) -> resources::Request {
        resources::Request {
            id: id.into(),
            session_id: "ses_synthetic".into(),
            input_id: None,
            assistant_message_id: None,
            connection_identity_digest: None,
            source: "step".into(),
            agent: "build".into(),
            model: session::Document::new(
                ycoding_schema::parse_json(r#"{"providerID":"local","id":"synthetic"}"#).unwrap(),
            )
            .unwrap(),
            route_id: "synthetic".into(),
            prompt_cache_key: "synthetic".into(),
            system_digest: "synthetic".into(),
            tool_digest: "synthetic".into(),
            request: 1,
            attempts: 1,
            invalidation: "none".into(),
            continuation: "full".into(),
            usage_reported: Some(1),
            cache_read_reported: None,
            cache_write_reported: None,
            timing: None,
            cost: Some(0.0),
            tokens: session::Document::new(
                ycoding_schema::parse_json(
                    r#"{"input":10,"output":20,"reasoning":5,"cache":{"read":3,"write":4}}"#,
                )
                .unwrap(),
            )
            .unwrap(),
            time_created: 1,
            usage_anchor: None,
            outcome: None,
        }
    }

    fn maintained(client: &crate::Client) {
        assert!(
            (0..100).any(|_| maintain(client).unwrap()),
            "usage totals were never prepared"
        );
    }

    #[test]
    fn a_cut_off_request_between_two_healthy_ones_leaves_the_totals_prepared() {
        let store = crate::Store::disposable(
            crate::Options::core(),
            crate::native::catalog(crate::native::DatabaseKind::Core),
            crate::Metadata::new([7; 16], 1),
        )
        .unwrap();
        let owner = || LosslessString::from("ses_synthetic");
        store
            .submit(move |tx| {
                crate::project::ProjectTable::insert(
                    tx,
                    &crate::project::Project {
                        id: "prj_synthetic".into(),
                        worktree: "/synthetic".into(),
                        vcs: None,
                        name: None,
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: vec![],
                        commands: None,
                    },
                )?;
                session::SessionTable::insert(
                    tx,
                    &session::Session {
                        id: owner(),
                        project_id: "prj_synthetic".into(),
                        workspace_id: None,
                        parent_id: None,
                        fork_session_id: None,
                        fork_message_id: None,
                        fork_seq: None,
                        directory: "/synthetic".into(),
                        path: None,
                        title: "Synthetic".into(),
                        cost: 0.0,
                        tokens_input: 0,
                        tokens_output: 0,
                        tokens_reasoning: 0,
                        tokens_cache_read: 0,
                        tokens_cache_write: 0,
                        revert: None,
                        permission: None,
                        autonomy: None,
                        autonomy_revision: 0,
                        orchestration_revision: 0,
                        agent: None,
                        model: None,
                        profile_binding: None,
                        daybreak: None,
                        time_created: 1,
                        time_updated: 1,
                        time_archived: None,
                        time_removed: None,
                        time_active: None,
                        time_pinned: None,
                        time_suspended: None,
                        usage_pruned_through: None,
                        origin: None,
                        scope: "bound".into(),
                    },
                )?;
                let numbered = |number, id| resources::Request {
                    request: number,
                    ..request(id)
                };
                for (number, id) in (1..).zip(["request_a", "request_b", "request_c"]) {
                    resources::RequestTable::insert(tx, &numbered(number, id))?;
                }
                tx.put::<Cut>(&numbered(2, "request_b"))
            })
            .unwrap()
            .wait()
            .unwrap();
        let client = store.client();
        let key = tuple_key(&[KeyPart::String(&"request_b".into())]);
        let stored = || client.snapshot().unwrap().get::<CutBytes>(&key).unwrap();
        let cut = stored();

        maintained(&client);
        let totals = session_totals(&client.snapshot().unwrap(), &owner()).unwrap();
        assert_eq!(totals.iter().map(|cell| cell.counts[0]).sum::<i64>(), 2);
        maintained(&client);
        assert_eq!(
            session_totals(&client.snapshot().unwrap(), &owner()).unwrap(),
            totals
        );
        assert_eq!(stored(), cut);
        store.shutdown().unwrap();
    }

    #[test]
    fn signed_bucket_codec_preserves_alignment_and_numeric_validation() {
        let mut row = Cell {
            family: "backend".into(),
            span: 1,
            bucket: 0,
            dimensions: Dimensions {
                session_id: "ses_synthetic".into(),
                project_id: "prj_synthetic".into(),
                directory: "/synthetic".into(),
                workspace_id: None,
                session_updated: 0,
                agent: "build".into(),
                source: "step".into(),
                model: session::Document::new(
                    ycoding_schema::parse_json(r#"{"providerID":"local","id":"synthetic"}"#)
                        .unwrap(),
                )
                .unwrap(),
                anchor_session_id: None,
                anchor_input_id: None,
                input_key: None,
                task_path: vec![],
            },
            counts: vec![0; COUNTS.len()],
            partial_cost_requests: 0,
            amounts: vec![Decimal::default(); AMOUNTS.len()],
            generation_rate: 0.0,
        };
        for (span, bucket, accepted) in [
            (1, i64::MIN, true),
            (1, i64::MAX, true),
            (1, -1, true),
            (60_000, -60_000, true),
            (900_000, -900_000, true),
            (1, 0, true),
            (60_000, 60_000, true),
            (900_000, 900_000, true),
            (60_000, -1, false),
            (900_000, -900_001, false),
            (60_000, i64::MIN, false),
            (900_000, i64::MAX, false),
            (60_000, 1, false),
            (900_000, 900_001, false),
            (0, 0, false),
            (i64::MIN, i64::MIN, false),
            (2, 0, false),
        ] {
            row.span = span;
            row.bucket = bucket;
            assert_eq!(
                CellTable::encode(&row).is_ok(),
                accepted,
                "encode {span}/{bucket}"
            );
            let mut bytes = vec![2];
            Field::encode(&row, &mut bytes).unwrap();
            assert_eq!(
                CellTable::decode(&bytes).is_ok(),
                accepted,
                "decode {span}/{bucket}"
            );
        }
        row.span = 1;
        row.bucket = -1;
        row.counts[0] = -1;
        assert!(CellTable::encode(&row).is_err());
        row.counts[0] = 0;
        let mut legacy = row.clone();
        legacy.counts.truncate(USAGE_REPORTED);
        legacy.amounts.pop();
        let mut bytes = vec![CODEC_V3];
        Field::encode(&legacy, &mut bytes).unwrap();
        assert_eq!(CellTable::decode(&bytes).unwrap(), row);
        row.counts[0] = 1;
        row.counts[6] = 1;
        row.counts[16] = 1;
        for (index, name) in AMOUNTS.iter().enumerate().take(11).skip(6) {
            row.amounts[index] = Decimal::from_i64(-1);
            assert!(CellTable::encode(&row).is_err(), "{name}");
            row.amounts[index] = Decimal::default();
        }
        row.generation_rate = f64::NAN;
        assert!(CellTable::encode(&row).is_err());
    }

    #[test]
    fn v3_compact_keys_stay_bounded_and_prefix_aligned() {
        let cell = Cell {
            family: "session".into(),
            span: 900_000,
            bucket: 1_760_000_700_000,
            dimensions: Dimensions {
                session_id: "ses_01j9xyz0123456789abcdefgh".into(),
                project_id: "prj_01j9xyz0123456789abcdefgh".into(),
                directory: "/Users/example/Workspace/Project/long-repository-path-name".into(),
                workspace_id: Some("wrk_01j9xyz0123456789abcdefgh".into()),
                session_updated: 1_760_000_700_123,
                agent: "orchestrator".into(),
                source: "step".into(),
                model: session::Document::new(
                    ycoding_schema::parse_json(
                        r#"{"providerID":"anthropic","id":"claude-sonnet-4-5","profile":"work-primary"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
                anchor_session_id: Some("ses_01j9anchor0123456789abcde".into()),
                anchor_input_id: Some("inp_01j9anchor0123456789abcde".into()),
                input_key: Some(r#"["ses_01j9xyz0123456789abcdefgh","inp_01j9xyz"]"#.into()),
                task_path: vec![
                    "ses_01j9parent0123456789abcde".into(),
                    "ses_01j9child0123456789abcdef".into(),
                ],
            },
            counts: {
                let mut c = vec![0; COUNTS.len()];
                c[0] = 1;
                c[6] = 1;
                c[16] = 1;
                c
            },
            partial_cost_requests: 0,
            amounts: vec![Decimal::default(); AMOUNTS.len()],
            generation_rate: 42.5,
        };
        let v3_cell_key = CellTable::primary_key(&cell);
        let v2_cell_key = cell.legacy_v2_key();
        assert!(
            v3_cell_key.len() < 200,
            "v3 cell key too large: {} (v2={})",
            v3_cell_key.len(),
            v2_cell_key.len()
        );
        assert!(v3_cell_key.len() * 4 < v2_cell_key.len());

        let bucket_prefix = tuple_key(&[
            KeyPart::String(&cell.family),
            KeyPart::I64(cell.span),
            KeyPart::I64(cell.bucket),
        ]);
        let session_prefix =
            analytics::session_cell_prefix(&bucket_prefix, &cell.dimensions.session_id).unwrap();
        assert!(v3_cell_key.starts_with(&session_prefix));

        let sample = Sample {
            cell: cell.clone(),
            metric: 1,
            value: Some(Decimal::from_i64(1234)),
            generation_rate: None,
            count: 2,
        };
        let v3_sample_key = SampleTable::primary_key(&sample);
        let v2_sample_key = sample.legacy_v2_key_for_cell(&v2_cell_key);
        assert!(
            v3_sample_key.len() < 256,
            "v3 sample key too large: {} (v2={})",
            v3_sample_key.len(),
            v2_sample_key.len()
        );
        assert!(v3_sample_key.starts_with(&Sample::cell_prefix(&v3_cell_key)));
        assert!(v3_sample_key.len() * 6 < v2_sample_key.len());

        let unpriced = Unpriced {
            cell: cell.clone(),
            context: Decimal::from_i64(100_000),
            requests: 1,
            tokens: vec![Decimal::default(); 5],
        };
        let v3_unpriced_key = UnpricedTable::primary_key(&unpriced);
        let v2_unpriced_key = unpriced.legacy_v2_key();
        assert!(v3_unpriced_key.len() < 220);
        assert!(v3_unpriced_key.starts_with(&v3_cell_key));
        assert!(v3_unpriced_key.len() * 6 < v2_unpriced_key.len());

        let raw_request_pk = tuple_key(&[KeyPart::String(&"req_01j9xyz0123456789abcdefgh".into())]);
        let leaf = Leaf {
            family: cell.family.clone(),
            source_id: source_id(&raw_request_pk),
            span: cell.span,
            contribution: cell,
            samples: vec![Some(Decimal::from_i64(10)), Some(Decimal::from_i64(100))],
            generation_sample: Some(42.5),
            context: Decimal::default(),
        };
        let v3_leaf_key = LeafTable::primary_key(&leaf);
        let v2_leaf_key = legacy_v2_leaf_key(&leaf.family, &leaf.source_id, leaf.span);
        assert!(v3_leaf_key.len() < 200);
        assert!(v3_leaf_key.len() * 3 < v2_leaf_key.len());
    }
}
