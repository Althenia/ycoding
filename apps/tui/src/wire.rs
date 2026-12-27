use serde_json::{Map, Number, Value};
use std::{
    io,
    rc::Rc,
    time::{Duration, Instant},
};
use ycoding_client::{Client, Domain, JsonValue, Scope, from_json, to_json};
use ycoding_schema::LosslessString;

pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Default)]
pub(crate) struct Recovery(Option<Rc<ReadGate>>);

struct ReadGate {
    started: Instant,
    ordinary: futures_util::lock::Mutex<()>,
    next: futures_util::lock::Mutex<Instant>,
}

impl Recovery {
    const GAP: Duration = Duration::from_millis(125);

    pub fn new(reconnecting: bool) -> Self {
        Self(reconnecting.then(|| {
            let started = Instant::now();
            Rc::new(ReadGate {
                started,
                ordinary: futures_util::lock::Mutex::new(()),
                next: futures_util::lock::Mutex::new(started),
            })
        }))
    }

    pub fn active(&self) -> bool {
        self.0.is_some()
    }

    pub async fn wait(&self) {
        let Some(gate) = &self.0 else { return };
        let _ordinary = gate.ordinary.lock().await;
        loop {
            let mut next = gate.next.lock().await;
            let now = Instant::now();
            if *next <= now {
                *next = now + Self::GAP;
                return;
            }
            let delay = *next - now;
            drop(next);
            compio::time::sleep(delay).await;
        }
    }

    pub async fn wait_for_shells(&self) {
        let Some(gate) = &self.0 else { return };
        let mut next = gate.next.lock().await;
        while let Some(delay) = next.checked_duration_since(Instant::now()) {
            compio::time::sleep(delay).await;
        }
        *next = Instant::now() + Self::GAP;
    }

    pub fn settled(&self) -> bool {
        self.0.as_ref().is_some_and(|gate| {
            gate.started.elapsed() >= READ_TIMEOUT
                && gate.ordinary.try_lock().is_some()
                && gate
                    .next
                    .try_lock()
                    .is_some_and(|at| at.elapsed() >= Duration::from_secs(1))
        })
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_READ_LIMIT: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

fn read_limit() -> Duration {
    #[cfg(test)]
    if let Some(limit) = TEST_READ_LIMIT.get() {
        return limit;
    }
    READ_TIMEOUT
}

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

#[derive(Default)]
pub(crate) struct Backoff {
    failures: u32,
    at: Option<std::time::Instant>,
}

impl Backoff {
    pub fn failed(&mut self, now: std::time::Instant) {
        self.failures = self.failures.saturating_add(1);
        let seconds = (1 << self.failures.min(5)).min(30);
        self.at = Some(now + std::time::Duration::from_secs(seconds));
    }

    pub fn succeeded(&mut self) {
        self.failures = 0;
        self.at = None;
    }

    pub fn at(&self) -> Option<std::time::Instant> {
        self.at
    }

    pub fn take_due(&mut self, now: std::time::Instant) -> bool {
        self.at.take_if(|at| *at <= now).is_some()
    }
}

pub(crate) async fn logged<T>(
    operation: &str,
    read: impl std::future::Future<Output = io::Result<T>>,
) -> io::Result<T> {
    let started = std::time::Instant::now();
    let result = read.await;
    if let Err(error) = &result {
        log_refresh_failure(operation, started.elapsed(), error);
    }
    result
}

fn log_refresh_failure(operation: &str, elapsed: std::time::Duration, error: &io::Error) {
    use std::io::Write as _;
    let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let channel = option_env!("YCODING_CHANNEL")
        .filter(|channel| !channel.is_empty())
        .unwrap_or("latest");
    let Some(directory) = ycoding_crash::log_directory(
        channel,
        variable("XDG_DATA_HOME").as_deref(),
        variable("HOME")
            .or_else(|| variable("USERPROFILE"))
            .as_deref(),
    ) else {
        return;
    };
    if ycoding_crash::ensure_private_directory(&directory).is_err() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(directory.join("tui.log"))
    {
        let _ = writeln!(
            file,
            "{} refresh failed operation={operation} duration_ms={} error={}",
            ycoding_crash::timestamp(std::time::SystemTime::now()),
            elapsed.as_millis(),
            crate::terminal::safe(&error.to_string()),
        );
    }
}

pub(crate) fn rows(reply: &Value) -> impl Iterator<Item = &Value> {
    reply["data"].as_array().into_iter().flatten()
}

fn convert(value: &JsonValue, text: &impl Fn(&LosslessString) -> Option<String>) -> Option<Value> {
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
        JsonValue::String(value) => Value::String(text(value)?),
        JsonValue::Array(values) => Value::Array(
            values
                .iter()
                .map(|value| convert(value, text))
                .collect::<Option<_>>()?,
        ),
        JsonValue::Object(values) => Value::Object(
            values
                .iter()
                .map(|(key, value)| Some((text(key)?, convert(value, text)?)))
                .collect::<Option<Map<_, _>>>()?,
        ),
    })
}

/// The value with unpaired surrogates replaced, for text a person reads.
pub(crate) fn readable(value: &JsonValue) -> Value {
    convert(value, &|text| {
        Some(
            text.to_utf8().unwrap_or_else(|_| {
                String::from_utf16_lossy(&text.code_units().collect::<Vec<_>>())
            }),
        )
    })
    .unwrap_or_default()
}

pub(crate) fn decode(value: Domain) -> io::Result<Value> {
    let value = to_json(value).map_err(|_| io::Error::other("invalid backend result"))?;
    convert(&value, &|text| text.to_utf8().ok())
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
    compio::time::timeout(read_limit(), client.call(operation, scope, request))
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
        Error::Server { type_name, .. } if type_name == "ycoding.v5.InvalidRequestError" => {
            io::ErrorKind::InvalidInput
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
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            error("SessionNotFoundError", "").kind(),
            io::ErrorKind::NotFound
        );
    }
}
