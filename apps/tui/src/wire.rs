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

pub(crate) fn rows(reply: &Value) -> impl Iterator<Item = &Value> {
    reply["data"].as_array().into_iter().flatten()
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

pub(crate) fn logical_identifier(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.encode_utf16().count() > 128
        || trimmed.starts_with('.')
        || trimmed.ends_with('.')
        || trimmed.starts_with('-')
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    const CREDENTIAL_PREFIXES: &[&str] = &[
        "sk-",
        "sk_live_",
        "sk_test_",
        "pk_live_",
        "pk_test_",
        "rk_live_",
        "rk_test_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "akia",
        "asia",
        "aiza",
        "ya29.",
        "hf_",
        "npm_",
        "pypi-",
    ];
    if CREDENTIAL_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return None;
    }
    if trimmed.starts_with("eyJ") && trimmed.matches('.').count() == 2 {
        return None;
    }
    Some(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_team_shell_reply_as_the_protocol_carries_it_lists_its_shells() {
        let name = ycoding_protocol::OPERATIONS
            .iter()
            .find(|operation| operation.diagnostic_name == "session.team.shell.list")
            .unwrap()
            .result_type
            .clone();
        let reply = json!({"truncated":false,"data":[{"id":"sh_child","ownerID":"ses_task_child","command":"sleep 900","status":"running","startedAt":1}]});
        let bytes = ycoding_protocol::domain_json::encode(
            &name,
            &encode(reply),
            ycoding_protocol::limits::INLINE_BODY_BYTES as usize,
        )
        .unwrap();
        let carried =
            decode(ycoding_protocol::domain_json::decode(&name, &bytes).unwrap()).unwrap();
        assert_eq!(
            rows(&carried)
                .map(|shell| (shell["id"].as_str(), shell["ownerID"].as_str()))
                .collect::<Vec<_>>(),
            [(Some("sh_child"), Some("ses_task_child"))]
        );
    }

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
