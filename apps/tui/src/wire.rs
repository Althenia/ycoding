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
    decode(read_domain(client, operation, scope, encode(request)).await?)
}

pub(crate) async fn read_domain(
    client: &Client,
    operation: &str,
    scope: Scope,
    request: Domain,
) -> io::Result<Domain> {
    compio::time::timeout(READ_TIMEOUT, client.call(operation, scope, request))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{operation} timed out")))?
        .map_err(|error| read_error(operation, error))
}

pub(crate) fn read_error(operation: &str, error: ycoding_client::Error) -> io::Error {
    use ycoding_client::Error;
    use ycoding_protocol::connection::ProtocolError;

    let kind = match &error {
        _ if error.service_unavailable() => io::ErrorKind::WouldBlock,
        Error::Transport(_)
        | Error::StreamInterrupted
        | Error::Unsent
        | Error::Unknown
        | Error::Protocol(ProtocolError::Closed | ProtocolError::Epoch)
        | Error::RequestRejected(ProtocolError::Closed | ProtocolError::Epoch) => {
            io::ErrorKind::ConnectionAborted
        }
        Error::Server { type_name, .. } if type_name == "ycoding.v5.SessionNotFoundError" => {
            io::ErrorKind::NotFound
        }
        Error::Server { type_name, .. } if type_name == "ycoding.v5.UnauthorizedError" => {
            io::ErrorKind::PermissionDenied
        }
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, format!("{operation} failed: {error}"))
}

pub(crate) fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn session_read_distinguishes_unavailability_from_invalid_input_and_absence() {
        let error = |name: &str, kind| {
            read_error(
                "session.get",
                ycoding_client::Error::Server {
                    type_name: format!("ycoding.v5.{name}"),
                    payload: encode(json!({"kind":kind,"message":"runtime not ready"})),
                },
            )
        };
        let unavailable = error("InvalidRequestError", "unavailable");
        assert_eq!(unavailable.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(
            unavailable.to_string(),
            "session.get failed: runtime not ready"
        );
        assert_eq!(
            error("ServiceUnavailableError", "").kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            error("InvalidRequestError", "invalid").kind(),
            io::ErrorKind::Other
        );
        assert_eq!(
            error("SessionNotFoundError", "").kind(),
            io::ErrorKind::NotFound
        );
    }
}
