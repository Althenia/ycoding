use crate::json;
use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};
use ycoding_schema::{JsonValue, parse_json, stringify_json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Authentication,
    ContentPolicy,
    InvalidRequest,
    InvalidProviderOutput,
    QuotaExceeded,
    RateLimit,
    ProviderInternal,
    UnknownProvider,
    Transport,
    Interrupted,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RateLimitDetails {
    pub retry_after_ms: Option<f64>,
    pub limit: BTreeMap<String, String>,
    pub remaining: BTreeMap<String, String>,
    pub reset: BTreeMap<String, String>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct HttpContext {
    pub method: String,
    pub url: String,
    pub request_headers: BTreeMap<String, String>,
    pub status: Option<u16>,
    pub response_headers: BTreeMap<String, String>,
    pub body: Option<String>,
    pub body_truncated: bool,
    pub request_id: Option<String>,
    pub rate_limit: Option<RateLimitDetails>,
}
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    pub reason: Reason,
    pub message: String,
    pub status: Option<u16>,
    pub code: Option<String>,
    pub retry_after_ms: Option<f64>,
    pub rate_limit: Option<Box<RateLimitDetails>>,
    pub http: Option<Box<HttpContext>>,
    pub provider_metadata: Option<Box<JsonValue>>,
    pub context_overflow: bool,
    pub authentication_kind: Option<AuthenticationKind>,
    pub transport_kind: Option<&'static str>,
    pub should_retry: Option<bool>,
    pub(crate) missing_terminal: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthenticationKind {
    Missing,
    Invalid,
    InsufficientPermissions,
}
impl Error {
    pub fn new(reason: Reason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
            status: None,
            code: None,
            retry_after_ms: None,
            rate_limit: None,
            http: None,
            provider_metadata: None,
            context_overflow: false,
            authentication_kind: None,
            transport_kind: None,
            should_retry: None,
            missing_terminal: false,
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(Reason::InvalidRequest, message)
    }
    pub fn output(message: impl Into<String>) -> Self {
        Self::new(Reason::InvalidProviderOutput, message)
    }
    pub fn transport(message: impl Into<String>, kind: &'static str) -> Self {
        Self {
            transport_kind: Some(kind),
            ..Self::new(Reason::Transport, message)
        }
    }
    pub fn missing_terminal() -> Self {
        Self {
            missing_terminal: true,
            ..Self::transport(
                "Provider stream ended without a terminal finish event",
                "read",
            )
        }
    }
    pub fn is_missing_terminal(&self) -> bool {
        self.missing_terminal
    }
    pub fn interrupted() -> Self {
        Self::new(Reason::Interrupted, "Provider attempt interrupted")
    }
}
#[derive(Default)]
pub struct Failure {
    pub message: String,
    pub status: Option<u16>,
    pub code: Option<String>,
    pub retry_after_ms: Option<f64>,
    pub rate_limit: Option<RateLimitDetails>,
    pub http: Option<HttpContext>,
    pub provider_metadata: Option<JsonValue>,
}
impl Failure {
    pub fn message(message: &str) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }
}

fn separated(text: &str, terms: &[&str], hyphen: bool) -> bool {
    text.match_indices(terms[0]).any(|(index, _)| {
        let mut rest = &text[index + terms[0].len()..];
        for term in &terms[1..] {
            if let Some(next) = rest.strip_prefix(term) {
                rest = next;
                continue;
            }
            let Some(ch) = rest.chars().next() else {
                return false;
            };
            if !(ch == '_' || hyphen && ch == '-' || ch.is_whitespace() || ch == '\u{feff}') {
                return false;
            }
            let Some(next) = rest[ch.len_utf8()..].strip_prefix(term) else {
                return false;
            };
            rest = next;
        }
        true
    })
}
fn digits(text: &str, comma: bool) -> Option<&str> {
    let count = text
        .bytes()
        .take_while(|byte| byte.is_ascii_digit() || comma && *byte == b',')
        .count();
    (count > 0).then(|| &text[count..])
}
fn numeric(text: &str, prefix: &str, comma: bool, suffix: &str) -> bool {
    text.match_indices(prefix).any(|(index, _)| {
        digits(&text[index + prefix.len()..], comma).is_some_and(|rest| rest.starts_with(suffix))
    })
}
pub fn is_context_overflow(message: &str) -> bool {
    let text = message.to_lowercase();
    if text.starts_with("throttling error:")
        || text.starts_with("service unavailable:")
        || text.contains("rate limit")
        || text.contains("too many requests")
    {
        return false;
    }
    if [
        "prompt is too long",
        "request_too_large",
        "input is too long for requested model",
        "exceeds the context window",
        "tokens in request more than max tokens allowed",
        "reduce the length of the messages",
        "exceeds the available context size",
        "greater than the context length",
        "context window exceeds limit",
        "exceeded model token limit",
        "context_length_exceeded",
        "context length exceeded",
        "context_length exceeded",
        "context length_exceeded",
        "request entity too large",
        "model_context_window_exceeded",
        "too many tokens",
        "token limit exceeded",
    ]
    .iter()
    .any(|part| text.contains(part))
    {
        return true;
    }
    if text.match_indices("exceeds ").any(|(index, _)| {
        let rest = &text[index + 8..];
        let rest = rest.strip_prefix("the ").unwrap_or(rest);
        let rest = rest
            .strip_prefix("model's ")
            .or_else(|| rest.strip_prefix("models "))
            .unwrap_or(rest);
        let Some(rest) = rest.strip_prefix("maximum context length") else {
            return false;
        };
        rest.strip_prefix(" of ")
            .and_then(|rest| digits(rest, true))
            .is_some_and(|rest| rest.starts_with(" token"))
            || rest
                .trim_start()
                .strip_prefix('(')
                .and_then(|rest| digits(rest, true))
                .is_some_and(|rest| rest.starts_with(')'))
    }) {
        return true;
    }
    if text
        .split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .any(|line| {
            ordered(line, &["input length", "exceeds", "context length"])
                || ordered(line, &["input token count", "exceeds the maximum"])
        })
    {
        return true;
    }
    if text.match_indices("input (").any(|(index, _)| {
        let Some(rest) = digits(&text[index + 7..], false)
            .and_then(|rest| rest.strip_prefix(" tokens) is longer than the model"))
        else {
            return false;
        };
        rest.strip_prefix("'s context length (")
            .or_else(|| rest.strip_prefix("s context length ("))
            .and_then(|rest| digits(rest, false))
            .is_some_and(|rest| rest.starts_with(" tokens)"))
    }) {
        return true;
    }
    if text.match_indices("prompt has ").any(|(index, _)| {
        let Some(rest) =
            digits(&text[index + 11..], true).and_then(|rest| rest.strip_prefix(" token"))
        else {
            return false;
        };
        let rest = rest.strip_prefix('s').unwrap_or(rest);
        rest.strip_prefix(", but the configured context size is ")
            .and_then(|rest| digits(rest, true))
            .is_some_and(|rest| rest.starts_with(" token"))
    }) {
        return true;
    }
    if numeric(&text, "maximum prompt length is ", false, "")
        || numeric(&text, "maximum context length is ", false, " tokens")
        || numeric(
            &text,
            "exceeds the maximum allowed input length of ",
            true,
            " token",
        )
        || numeric(
            &text,
            "exceeds maximum allowed input length of ",
            true,
            " token",
        )
        || numeric(&text, "exceeds the limit of ", false, "")
        || numeric(&text, "context length is only ", false, " tokens")
        || numeric(
            &text,
            "too large for model with ",
            false,
            " maximum context length",
        )
    {
        return true;
    }
    if text.contains("prompt too long; exceeded context length")
        || text.contains("prompt too long; exceeded max context length")
    {
        return true;
    }
    (text.starts_with("400") || text.starts_with("413"))
        && text[3..]
            .trim_start()
            .strip_prefix("status code")
            .unwrap_or(text[3..].trim_start())
            .trim_start()
            .starts_with("(no body)")
}
fn ordered(text: &str, parts: &[&str]) -> bool {
    let mut rest = text;
    for part in parts {
        let Some(index) = rest.find(part) else {
            return false;
        };
        rest = &rest[index + part.len()..];
    }
    true
}
fn codes(value: &str) -> Vec<String> {
    let mut codes = Vec::new();
    if let Some((prefix, _)) = value.trim_start().split_once(':')
        && prefix
            .trim_end()
            .starts_with(|ch: char| ch.is_ascii_alphabetic())
        && prefix
            .trim_end()
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
    {
        codes.push(prefix.trim_end().to_lowercase());
    }
    if let Ok(value) = parse_json(value) {
        let error = json::get(&value, "error");
        for code in [
            json::get(&value, "code"),
            error.and_then(|error| json::get(error, "code")),
            error
                .and_then(|error| json::get(error, "details"))
                .and_then(|details| json::get(details, "error_code")),
            error.and_then(|error| json::get(error, "status")),
            error.and_then(|error| json::get(error, "type")),
        ]
        .into_iter()
        .flatten()
        .filter_map(json::text)
        .filter(|code| !code.is_empty())
        {
            codes.push(code.to_lowercase());
        }
        if let Some(details) = error
            .and_then(|error| json::get(error, "details"))
            .and_then(json::array)
        {
            for detail in details {
                if let Some(reason) = json::get(detail, "reason")
                    .and_then(json::text)
                    .filter(|reason| !reason.is_empty())
                {
                    codes.push(reason.to_lowercase());
                }
                if let Some(violations) = json::get(detail, "violations").and_then(json::array) {
                    for violation in violations {
                        if let Some(quota_id) = json::get(violation, "quotaId")
                            .and_then(json::text)
                            .filter(|quota_id| !quota_id.is_empty())
                        {
                            codes.push(quota_id.to_lowercase());
                        }
                    }
                }
            }
        }
    }
    codes
}
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
fn header_get<'a>(headers: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    headers.get(key).map(String::as_str).or_else(|| {
        headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.as_str())
    })
}
fn has_word(haystack: &str, target: &str) -> bool {
    haystack
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|word| word == target)
}
fn format_rate_limit_message(
    mut message: String,
    details: Option<&RateLimitDetails>,
    retry_after_ms: Option<f64>,
) -> String {
    let mut hints = Vec::new();
    if details.is_some_and(|details| {
        details
            .limit
            .keys()
            .chain(details.remaining.keys())
            .chain(details.reset.keys())
            .any(|scope| scope == "unified" || scope.starts_with("unified-"))
    }) {
        hints.push("Claude subscription usage limit reached".into());
    }
    if let Some(ms) = retry_after_ms {
        let seconds = (ms / 1000.0).max(0.0).round();
        let value = if seconds < 120.0 {
            format!("{seconds}s")
        } else {
            let minutes = (seconds / 60.0).round();
            if minutes < 120.0 {
                format!("{minutes}m")
            } else {
                format!("{}h", (minutes / 60.0).round())
            }
        };
        hints.push(format!("retry after {value}"));
    }
    if let Some(details) = details {
        hints.extend(
            details
                .reset
                .iter()
                .map(|(scope, value)| format!("{scope} resets at {value}")),
        );
    }
    if !hints.is_empty() {
        message.push_str(&format!(" ({})", hints.join("; ")));
    }
    message
}
pub(crate) fn classify_json_error(event: &JsonValue, fallback_message: &str) -> Error {
    let error = json::get(event, "error");
    let code = error
        .and_then(|value| {
            json::get(value, "status")
                .or_else(|| json::get(value, "code"))
                .or_else(|| json::get(value, "type"))
        })
        .and_then(json::text)
        .filter(|value| !value.is_empty())
        .map(String::from);
    let status = error
        .and_then(|value| json::get(value, "code"))
        .or_else(|| json::get(event, "status"))
        .and_then(json::number)
        .filter(|value| (100.0..=599.0).contains(value) && value.fract() == 0.0)
        .map(|value| value as u16);
    let message = error
        .and_then(|value| json::get(value, "message"))
        .and_then(json::text)
        .filter(|value| !value.is_empty())
        .map(String::from)
        .or_else(|| {
            error
                .and_then(json::text)
                .filter(|value| !value.is_empty())
                .map(String::from)
        })
        .or_else(|| {
            code.as_ref()
                .map(|code| format!("Provider reported {code}"))
        })
        .unwrap_or_else(|| fallback_message.into());
    let serialized = stringify_json(event);
    let mut classified = classify(Failure {
        message: serialized,
        status,
        code,
        ..Failure::default()
    });
    classified.message = if classified.reason == Reason::RateLimit {
        format_rate_limit_message(
            message,
            classified.rate_limit.as_deref(),
            classified.retry_after_ms,
        )
    } else {
        message
    };
    classified
}
pub fn classify(input: Failure) -> Error {
    let body = input
        .http
        .as_ref()
        .and_then(|http| http.body.as_deref())
        .unwrap_or("");
    let codes: Vec<_> = input
        .code
        .iter()
        .map(|code| code.to_lowercase())
        .chain(codes(body))
        .chain(codes(&input.message))
        .collect();
    let source_body = if body.is_empty() {
        input.message.as_str()
    } else {
        body
    };
    let text = source_body.to_lowercase();
    let client = input
        .status
        .is_none_or(|status| (400..500).contains(&status));
    let overflow = client
        && (codes.iter().any(|code| {
            matches!(
                code.as_str(),
                "context_length_exceeded" | "model_context_window_exceeded"
            )
        }) || is_context_overflow(&text));
    let has_resource_exhausted = codes.iter().any(|code| code == "resource_exhausted");
    let per_minute_signal = text.contains("per minute")
        || text.contains("perminute")
        || has_word(&text, "rpm")
        || has_word(&text, "tpm")
        || text.contains("rate_limit_exceeded")
        || codes.iter().any(|code| {
            code.contains("perminute")
                || code == "rate_limit_exceeded"
                || has_word(code, "rpm")
                || has_word(code, "tpm")
        });
    let daily_or_billing_signal = text.contains("perday")
        || text.contains("per day")
        || text.contains("today's")
        || text.contains("limit: 0")
        || text.contains("billing")
        || codes
            .iter()
            .any(|code| code.contains("perday") || code.contains("billing"));
    let quota_exceeded_signal = separated(&text, &["quota", "exceeded"], true)
        || codes.iter().any(|code| code == "quota_exceeded");
    let resource_or_429 =
        input.status == Some(429) || (input.status.is_none() && has_resource_exhausted);
    let reason = if overflow {
        Reason::InvalidRequest
    } else if separated(&text, &["content", "policy"], true)
        || text.contains("content_filter")
        || text.contains("safety")
    {
        Reason::ContentPolicy
    } else if input.status == Some(402)
        || codes.iter().any(|code| {
            matches!(
                code.as_str(),
                "insufficient_quota"
                    | "usage_not_included"
                    | "billing_error"
                    | "spend_limit_reached"
                    | "enforced_spend_limit_reached"
                    | "usage_limit_reached"
                    | "billing_hard_limit_reached"
                    | "credit_balance_exhausted"
                    | "credit_balance_too_low"
                    | "insufficient_credits"
                    | "payment_required"
                    | "organization_spend_limit_exceeded"
                    | "project_spend_limit_exceeded"
                    | "api_key_spend_limit_exceeded"
                    | "organization_usage_limit_exceeded"
                    | "hard_limit_reached"
            )
        })
        || text.contains("credit balance is too low")
        || text.contains("out of extra usage")
        || (input.status == Some(429) && separated(&text, &["insufficient", "quota"], true))
        || (resource_or_429
            && (daily_or_billing_signal || (quota_exceeded_signal && !per_minute_signal)))
    {
        Reason::QuotaExceeded
    } else if matches!(input.status, Some(401 | 403))
        || codes.iter().any(|code| {
            matches!(
                code.as_str(),
                "authentication_error"
                    | "permission_error"
                    | "permission_denied"
                    | "invalid_api_key"
                    | "token_expired"
                    | "expired_api_key"
                    | "invalid_token"
                    | "invalid_grant"
                    | "account_deactivated"
                    | "unauthenticated"
            )
        })
    {
        Reason::Authentication
    } else if codes.iter().any(|code| {
        matches!(
            code.as_str(),
            "invalid_prompt"
                | "invalid_request_error"
                | "validationexception"
                | "model_not_found"
                | "not_found_error"
                | "not_found"
        )
    }) {
        Reason::InvalidRequest
    } else if (resource_or_429 && per_minute_signal && !daily_or_billing_signal)
        || (input.status == Some(429) && has_resource_exhausted)
        || codes.iter().any(|code| {
            code.contains("rate_limit")
                || matches!(
                    code.as_str(),
                    "too_many_requests" | "throttlingexception" | "slow_down"
                )
        })
        || text.contains("rate increased too quickly")
        || separated(&text, &["rate", "limit"], true)
        || separated(&text, &["too", "many", "requests"], false)
    {
        Reason::RateLimit
    } else if codes.iter().any(|code| {
        matches!(
            code.as_str(),
            "api_error"
                | "internal_error"
                | "internalserverexception"
                | "modelstreamerrorexception"
                | "overloaded_error"
                | "server_error"
                | "server_is_overloaded"
                | "serviceunavailableexception"
                | "timeout_error"
        ) || code.contains("exhausted")
            || code.contains("unavailable")
    }) {
        Reason::ProviderInternal
    } else if input.status == Some(429) {
        Reason::RateLimit
    } else if input.status == Some(408)
        || input
            .status
            .is_some_and(|status| (500..600).contains(&status))
        || input.status.is_none()
            && text
                .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .any(|word| matches!(word, "overload" | "overloaded" | "overload_error"))
    {
        Reason::ProviderInternal
    } else if matches!(input.status, Some(400 | 404 | 409 | 410 | 413 | 422)) {
        Reason::InvalidRequest
    } else {
        Reason::UnknownProvider
    };
    let should_retry = input
        .http
        .as_ref()
        .and_then(|http| header_get(&http.response_headers, "x-should-retry"))
        .and_then(|value| {
            let trimmed = value.trim();
            if trimmed.eq_ignore_ascii_case("true") {
                Some(true)
            } else if trimmed.eq_ignore_ascii_case("false") {
                Some(false)
            } else {
                None
            }
        });
    let details = input
        .rate_limit
        .or_else(|| input.http.as_ref().and_then(|http| http.rate_limit.clone()));
    let retry_after_ms = input
        .retry_after_ms
        .or_else(|| details.as_ref().and_then(|details| details.retry_after_ms))
        .or_else(|| {
            input
                .http
                .as_ref()
                .and_then(|http| retry_after_ms(&http.response_headers, now_ms()))
        })
        .or_else(|| body_retry_after_ms(source_body, now_ms()));
    let message = if reason == Reason::RateLimit {
        format_rate_limit_message(input.message, details.as_ref(), retry_after_ms)
    } else {
        input.message
    };
    let code = input.code.or_else(|| codes.first().cloned());
    Error {
        reason,
        message,
        status: input.status,
        code,
        retry_after_ms,
        rate_limit: details.map(Box::new),
        http: input.http.map(Box::new),
        provider_metadata: input.provider_metadata.map(Box::new),
        context_overflow: overflow,
        authentication_kind: if reason == Reason::Authentication {
            Some(
                if input.status == Some(403)
                    || codes.iter().any(|code| {
                        matches!(code.as_str(), "permission_error" | "permission_denied")
                    })
                {
                    AuthenticationKind::InsufficientPermissions
                } else {
                    AuthenticationKind::Invalid
                },
            )
        } else {
            None
        },
        transport_kind: None,
        should_retry,
        missing_terminal: false,
    }
}
pub fn retry_after_ms(headers: &BTreeMap<String, String>, now_ms: i64) -> Option<f64> {
    if let Some(value) = header_get(headers, "retry-after-ms").and_then(js_number) {
        return Some(value.max(0.0));
    }
    if let Some(value) = header_get(headers, "retry-after").filter(|value| !value.trim().is_empty())
    {
        if let Some(value) = js_number(value) {
            return Some((value * 1000.0).max(0.0));
        }
        if let Some(at) = parse_date(value) {
            return Some(((at - now_ms) as f64).max(0.0));
        }
    }
    if let Some(delay) = anthropic_reset_retry_after_ms(headers, now_ms) {
        return Some(delay);
    }
    x_ratelimit_reset_retry_after_ms(headers, now_ms)
}
fn parse_reset_timestamp_ms(value: &str, now_ms: i64) -> Option<f64> {
    if let Some(number) = js_number(value).filter(|number| *number >= 0.0) {
        let at_ms = if number < 10_000_000_000.0 {
            number * 1000.0
        } else {
            number
        };
        return Some((at_ms - now_ms as f64).max(0.0));
    }
    parse_date(value).map(|at| ((at - now_ms) as f64).max(0.0))
}
fn anthropic_reset_retry_after_ms(headers: &BTreeMap<String, String>, now_ms: i64) -> Option<f64> {
    let mut best: Option<f64> = None;
    for (name, value) in headers {
        let lower = name.to_lowercase();
        let Some(scope) = lower
            .strip_prefix("anthropic-ratelimit-")
            .and_then(|rest| rest.strip_suffix("-reset"))
            .filter(|scope| !scope.is_empty())
        else {
            continue;
        };
        let status_key = format!("anthropic-ratelimit-{scope}-status");
        let remaining_key = format!("anthropic-ratelimit-{scope}-remaining");
        let rejected = header_get(headers, &status_key)
            .is_some_and(|status| status.trim().eq_ignore_ascii_case("rejected"));
        let exhausted = header_get(headers, &remaining_key)
            .and_then(js_number)
            .is_some_and(|remaining| remaining <= 0.0);
        if !(rejected || exhausted) {
            continue;
        }
        if let Some(delay) = parse_reset_timestamp_ms(value, now_ms) {
            best = Some(best.map_or(delay, |current| current.max(delay)));
        }
    }
    best
}
fn x_ratelimit_reset_retry_after_ms(
    headers: &BTreeMap<String, String>,
    now_ms: i64,
) -> Option<f64> {
    let mut exhausted_best: Option<f64> = None;
    let mut any_best: Option<f64> = None;
    for scope in ["requests", "tokens", "project-tokens"] {
        let reset_key = format!("x-ratelimit-reset-{scope}");
        let Some(value) = header_get(headers, &reset_key) else {
            continue;
        };
        let Some(delay) = parse_duration_ms(value)
            .or_else(|| parse_date(value).map(|at| ((at - now_ms) as f64).max(0.0)))
        else {
            continue;
        };
        any_best = Some(any_best.map_or(delay, |current| current.max(delay)));
        let remaining_key = format!("x-ratelimit-remaining-{scope}");
        if header_get(headers, &remaining_key)
            .and_then(js_number)
            .is_some_and(|remaining| remaining <= 0.0)
        {
            exhausted_best = Some(exhausted_best.map_or(delay, |current| current.max(delay)));
        }
    }
    exhausted_best.or(any_best)
}
fn parse_duration_ms(value: &str) -> Option<f64> {
    let mut rest = value.trim();
    if rest.is_empty() {
        return None;
    }
    let mut total = 0.0;
    let mut segments = 0usize;
    while !rest.is_empty() {
        let mut digits_seen = false;
        let mut dot_seen = false;
        let mut num_end = 0;
        for (index, ch) in rest.char_indices() {
            if ch.is_ascii_digit() {
                digits_seen = true;
                num_end = index + ch.len_utf8();
            } else if ch == '.' && !dot_seen {
                dot_seen = true;
                num_end = index + ch.len_utf8();
            } else {
                break;
            }
        }
        if !digits_seen {
            return None;
        }
        let amount = rest[..num_end].parse::<f64>().ok()?;
        if !amount.is_finite() || amount < 0.0 {
            return None;
        }
        rest = &rest[num_end..];
        let (multiplier, next) = if let Some(next) = rest.strip_prefix("ms") {
            (1.0, next)
        } else if let Some(next) = rest
            .strip_prefix("us")
            .or_else(|| rest.strip_prefix("µs"))
            .or_else(|| rest.strip_prefix("μs"))
        {
            (0.001, next)
        } else if let Some(next) = rest.strip_prefix("ns") {
            (0.000_001, next)
        } else if let Some(next) = rest.strip_prefix('h') {
            (3_600_000.0, next)
        } else if let Some(next) = rest.strip_prefix('m') {
            (60_000.0, next)
        } else {
            let next = rest.strip_prefix('s')?;
            (1000.0, next)
        };
        total += amount * multiplier;
        rest = next;
        segments += 1;
    }
    (segments > 0 && total.is_finite() && total >= 0.0).then_some(total)
}
fn body_retry_after_ms(raw: &str, now_ms: i64) -> Option<f64> {
    let value = parse_json(raw).ok()?;
    let containers = [Some(&value), json::get(&value, "error")];
    for container in containers.into_iter().flatten() {
        if let Some(seconds) = json::get(container, "resets_in_seconds")
            .and_then(json::number)
            .filter(|value| value.is_finite() && *value >= 0.0)
        {
            return Some(seconds * 1000.0);
        }
        if let Some(reset) = json::get(container, "resets_at") {
            if let Some(at) = json::number(reset).filter(|value| value.is_finite() && *value >= 0.0)
            {
                let at_ms = if at < 10_000_000_000.0 {
                    at * 1000.0
                } else {
                    at
                };
                return Some((at_ms - now_ms as f64).max(0.0));
            }
            if let Some(text) = json::text(reset)
                && let Some(at_ms) = parse_date(text)
            {
                return Some(((at_ms - now_ms) as f64).max(0.0));
            }
        }
        if let Some(details) = json::get(container, "details").and_then(json::array) {
            for detail in details {
                if let Some(delay) = json::get(detail, "retryDelay")
                    .and_then(json::text)
                    .and_then(parse_duration_ms)
                {
                    return Some(delay);
                }
            }
        }
    }
    None
}
fn js_number(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let number = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok().map(|value| value as f64)
    } else {
        trimmed.parse::<f64>().ok()
    };
    number.filter(|value| value.is_finite())
}
fn parse_date(value: &str) -> Option<i64> {
    let value = value.trim();
    let tokens: Vec<_> = value.split_whitespace().collect();
    let (year, month, day, time, offset_ms) = if tokens.len() >= 5 && tokens[0].ends_with(',') {
        let months = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        (
            tokens[3].parse::<i64>().ok()?,
            months
                .iter()
                .position(|month| month.eq_ignore_ascii_case(tokens[2]))? as i64
                + 1,
            tokens[1].parse::<i64>().ok()?,
            tokens[4],
            0i64,
        )
    } else {
        let (date, time) = value.split_once('T').or_else(|| value.split_once('t'))?;
        let date: Vec<_> = date.split('-').collect();
        if date.len() != 3 {
            return None;
        }
        let (clock, offset_ms) =
            if let Some(clock) = time.strip_suffix('Z').or_else(|| time.strip_suffix('z')) {
                (clock, 0i64)
            } else if let Some(pos) = time.rfind(['+', '-']) {
                let sign = if time.as_bytes()[pos] == b'+' { 1 } else { -1 };
                let tz = &time[pos + 1..];
                let (tz_h, tz_m) = if let Some((h, m)) = tz.split_once(':') {
                    (h, m)
                } else if tz.len() == 4 {
                    (&tz[..2], &tz[2..])
                } else {
                    return None;
                };
                if tz_h.len() != 2 || tz_m.len() != 2 {
                    return None;
                }
                let tz_h = tz_h.parse::<i64>().ok()?;
                let tz_m = tz_m.parse::<i64>().ok()?;
                if !(0..24).contains(&tz_h) || !(0..60).contains(&tz_m) {
                    return None;
                }
                (&time[..pos], sign * (tz_h * 3600 + tz_m * 60) * 1000)
            } else {
                (time, 0i64)
            };
        (
            date[0].parse().ok()?,
            date[1].parse().ok()?,
            date[2].parse().ok()?,
            clock,
            offset_ms,
        )
    };
    let time: Vec<_> = time.split(':').collect();
    if time.len() != 3 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let hour = time[0].parse::<i64>().ok()?;
    let minute = time[1].parse::<i64>().ok()?;
    let second = time[2].parse::<f64>().ok()?;
    if !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0.0..60.0).contains(&second) {
        return None;
    }
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    Some((days * 86400 + hour * 3600 + minute * 60) * 1000 + (second * 1000.0) as i64 - offset_ms)
}
pub fn rate_limit_details(
    headers: &BTreeMap<String, String>,
    retry_after_ms: Option<f64>,
) -> Option<RateLimitDetails> {
    let mut details = RateLimitDetails {
        retry_after_ms,
        ..RateLimitDetails::default()
    };
    for (name, value) in headers {
        let scoped = ["limit", "remaining", "reset"]
            .into_iter()
            .find_map(|kind| {
                name.strip_prefix(&format!("x-ratelimit-{kind}-"))
                    .map(|scope| (scope, kind))
            });
        let scoped = scoped.or_else(|| {
            name.strip_prefix("anthropic-ratelimit-").and_then(|name| {
                ["limit", "remaining", "reset"]
                    .into_iter()
                    .find_map(|kind| {
                        name.strip_suffix(&format!("-{kind}"))
                            .map(|scope| (scope, kind))
                    })
            })
        });
        if let Some((scope, kind)) = scoped.filter(|(scope, _)| !scope.is_empty()) {
            match kind {
                "limit" => &mut details.limit,
                "remaining" => &mut details.remaining,
                _ => &mut details.reset,
            }
            .insert(scope.into(), value.clone());
        }
    }
    if retry_after_ms.is_none()
        && details.limit.is_empty()
        && details.remaining.is_empty()
        && details.reset.is_empty()
    {
        None
    } else {
        Some(details)
    }
}
