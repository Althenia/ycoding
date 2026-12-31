use crate::{
    DecodeError, DecodeErrorKind, DomainEncode, JsonObject, JsonPath, JsonValue, ObjectDecoder,
    money::Usd,
    schema::{NonNegativeInt, PositiveInt},
};

pub const MAX_CONTEXT_ATTEMPTS: usize = 32;

crate::schema::record_type!(ContextItem {
    fresh: NonNegativeInt => "fresh", replayed: NonNegativeInt => "replayed",
    retained: NonNegativeInt => "retained", tokens: NonNegativeInt => "tokens"
} {});
crate::schema::record_type!(AttemptContext {
    attempt: PositiveInt => "attempt", withheld: NonNegativeInt => "withheld", dropped: NonNegativeInt => "dropped"
} {
    recall: bool => "recall", harness: bool => "harness",
    memory: ContextItem => "memory", skills: ContextItem => "skills", lessons: ContextItem => "lessons",
    notice: ContextItem => "notice", delegated: ContextItem => "delegated", other: ContextItem => "other"
});

pub(crate) fn read_measurement(
    source: &ObjectDecoder<'_>,
    path: &JsonPath,
    target: &mut JsonObject,
) -> Result<(), DecodeError> {
    source.literal("measurementVersion", &JsonValue::Number(2.0))?;
    let count = source.field::<NonNegativeInt>("attempts")?.get();
    let priced = source.field::<NonNegativeInt>("pricedAttempts")?;
    let reported = source.field::<NonNegativeInt>("reportedAttempts")?;
    let known = source.optional::<Usd>("knownCost")?;
    let total = source.optional::<Usd>("cost")?;
    let error = |field: &str| {
        path.key(field).error(DecodeErrorKind::Expected(
            "consistent provider attempt measurement",
        ))
    };
    if count == 0
        && (!matches!(
            source.field::<super::Outcome>("outcome")?,
            super::Outcome::Failed | super::Outcome::Cancelled
        ) || source.field::<bool>("usageReported")?)
    {
        return Err(error("attempts"));
    }
    if priced.get() > reported.get()
        || reported.get() > count
        || known.is_some() != (priced.get() != 0)
        || known.is_some_and(|cost| cost.get() < 0.0)
        || total.is_some() && (total != known || priced.get() != count)
    {
        return Err(error("pricedAttempts"));
    }
    let raw = source.field::<JsonValue>("exposures")?;
    if !matches!(&raw,JsonValue::Array(items) if items.len() <= MAX_CONTEXT_ATTEMPTS && items.len() as i64 <= count)
    {
        return Err(error("exposures"));
    }
    let exposures = source.field::<Vec<AttemptContext>>("exposures")?;
    let mut previous = 0;
    for exposure in &exposures {
        if exposure.attempt.get() <= previous || exposure.attempt.get() > count {
            return Err(error("exposures"));
        }
        previous = exposure.attempt.get();
    }
    target.insert("measurementVersion".into(), JsonValue::Number(2.0));
    target.insert("exposures".into(), exposures.encode());
    target.insert("pricedAttempts".into(), priced.encode());
    target.insert("reportedAttempts".into(), reported.encode());
    if let Some(known) = known {
        target.insert("knownCost".into(), known.encode());
    }
    Ok(())
}
