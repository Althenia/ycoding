use serde_json::{Map, Number, Value};
use std::{io, time::Duration};
use ycoding_client::{Client, Domain, JsonValue, Scope, from_json, to_json};

pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(8);

pub(crate) fn encode(value: Value) -> Domain {
    fn convert(value: Value) -> JsonValue {
        match value {
            Value::Null => JsonValue::Null,
            Value::Bool(value) => JsonValue::Bool(value),
            Value::Number(value) => JsonValue::Number(value.as_f64().unwrap_or_default()),
            Value::String(value) => JsonValue::String(value.into()),
            Value::Array(values) => JsonValue::Array(values.into_iter().map(convert).collect()),
            Value::Object(values) => {
                let JsonValue::Object(mut result) = JsonValue::Object(Default::default()) else {
                    unreachable!()
                };
                for (key, value) in values {
                    result.insert(key.into(), convert(value));
                }
                JsonValue::Object(result)
            }
        }
    }
    from_json(convert(value))
}

pub(crate) fn decode(value: Domain) -> io::Result<Value> {
    fn convert(value: &JsonValue) -> Option<Value> {
        Some(match value {
            JsonValue::Null => Value::Null,
            JsonValue::Bool(value) => Value::Bool(*value),
            JsonValue::Number(value) => {
                let value = *value;
                if value.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&value) {
                    Value::Number(Number::from(value as u64))
                } else if value.fract() == 0.0 && (-9_007_199_254_740_991.0..0.0).contains(&value) {
                    Value::Number(Number::from(value as i64))
                } else {
                    Value::Number(Number::from_f64(value)?)
                }
            }
            JsonValue::String(value) => Value::String(value.to_utf8().ok()?),
            JsonValue::Array(values) => {
                Value::Array(values.iter().map(convert).collect::<Option<_>>()?)
            }
            JsonValue::Object(values) => Value::Object(
                values
                    .iter()
                    .map(|(key, value)| Some((key.to_utf8().ok()?, convert(value)?)))
                    .collect::<Option<Map<_, _>>>()?,
            ),
        })
    }
    let value = to_json(value).map_err(|_| io::Error::other("invalid backend result"))?;
    convert(&value)
        .ok_or_else(|| io::Error::other("backend result contains unrepresentable values"))
}

pub(crate) async fn read(
    client: &Client,
    operation: &str,
    scope: Scope,
    request: Value,
) -> io::Result<Value> {
    let result =
        compio::time::timeout(READ_TIMEOUT, client.call(operation, scope, encode(request)))
            .await
            .map_err(|_| io::Error::other(format!("{operation} timed out")))?
            .map_err(|error| io::Error::other(format!("{operation} failed: {error}")))?;
    decode(result)
}

pub(crate) fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|value| !value.is_empty())
}
