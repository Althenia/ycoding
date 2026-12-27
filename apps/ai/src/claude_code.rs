use crate::{
    Error,
    anthropic::AnthropicMessages,
    auth::{Auth, Credential, Input, Secret},
    cache::{ThinkingMode, anthropic_capabilities},
    json::{self, get, s},
    llm::{Event, Request, Usage},
    provider_error::{AuthenticationKind, Reason},
    route::{Executor, Prepared, Protocol, Route, StreamParser},
};
use http::header::{HeaderMap, HeaderName, HeaderValue};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::{Arc, LazyLock},
};
use ycoding_schema::{
    JsonValue, LosslessString, provider, provider_usage::Observation, schema::NonNegativeInt,
};

pub const IDENTITY: &str = "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK.";
const BILLING: &str = "x-anthropic-billing-header";
const INTERLEAVED: &str = "interleaved-thinking-2025-05-14";
const LONG_CONTEXT: &str = "context-1m-2025-08-07";
const ADVISOR_TOOL: &str = "advisor-tool-2026-03-01";
const EXTENDED_CACHE_TTL: &str = "extended-cache-ttl-2025-04-11";
const THINKING_BINDING: &str = "thinking-binding-controls-2026-08-01";
const PER_TURN_CONTROL: &str = "per-turn-control-2026-07-01";
const MID_CONVERSATION_TOOL_CHANGES: &str = "mid-conversation-tool-changes-2026-07-01";
const CLAUDE_CODE_RUNTIME_VERSION: &str = "v26.12.1";
pub const RECONNECT: &str = "Claude profile requires reconnect. Sign in to this profile again.";

#[derive(Clone, Debug)]
pub struct Credentials {
    pub access_token: Secret,
    pub subscription_type: Option<String>,
}
pub type Resolution<'a> = Pin<Box<dyn Future<Output = Result<Credentials, Error>> + Send + 'a>>;
#[derive(Debug)]
pub struct ObservationError;

pub trait Account: Send + Sync {
    fn resolve(&self, force_refresh: bool) -> Resolution<'_>;
    fn billing_sample(&self, session: &str) -> Option<LosslessString>;
    fn observe(&self, observation: Observation) -> Result<(), ObservationError>;
    fn profile_source(&self) -> Option<String> {
        None
    }
    fn binding_recovery(
        &self,
        _session: &str,
        _provider: &LosslessString,
        _model: &LosslessString,
    ) -> Result<bool, Error> {
        Ok(false)
    }
    fn remember_binding<'a>(
        &'a self,
        _session: &'a str,
        _provider: &'a LosslessString,
        _model: &'a LosslessString,
    ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

pub fn reconnect() -> Error {
    Error {
        authentication_kind: Some(AuthenticationKind::Invalid),
        ..Error::new(Reason::Authentication, RECONNECT)
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub version: String,
    pub entrypoint: String,
    pub user_agent: String,
    pub beta_flags: String,
    pub debug_file: Option<std::path::PathBuf>,
}
impl Default for Settings {
    fn default() -> Self {
        let version = std::env::var("ANTHROPIC_CLI_VERSION").unwrap_or_else(|_| "2.1.358".into());
        Self {
            user_agent: std::env::var("ANTHROPIC_USER_AGENT")
                .unwrap_or_else(|_| format!("claude-cli/{version} (external, sdk-cli)")),
            version,
            entrypoint: std::env::var("CLAUDE_CODE_ENTRYPOINT")
                .unwrap_or_else(|_| "sdk-cli".into()),
            beta_flags: std::env::var("ANTHROPIC_BETA_FLAGS").unwrap_or_default(),
            debug_file: std::env::var("CLAUDE_AUTH_DEBUG")
                .ok()
                .filter(|value| !value.is_empty() && value != "1")
                .map(Into::into),
        }
    }
}
impl Settings {
    pub fn from_environment(data_directory: &std::path::Path) -> Self {
        let mut settings = Self::default();
        if std::env::var("CLAUDE_AUTH_DEBUG").as_deref() == Ok("1") {
            settings.debug_file = Some(data_directory.join("claude-auth-debug.log"));
        }
        settings
    }
}

fn supports_effort(capabilities: &crate::cache::Capabilities) -> bool {
    !capabilities.effort.is_empty()
        || match (
            capabilities.family,
            capabilities.generation,
            capabilities.minor,
        ) {
            ("opus", Some(4), Some(minor)) => minor >= 5,
            ("sonnet" | "haiku", Some(4), Some(minor)) => minor >= 6,
            (_, Some(generation), _) => generation >= 5,
            _ => false,
        }
}

pub fn model_betas(
    model: &LosslessString,
    configured: &str,
    excluded: &BTreeSet<String>,
) -> Vec<String> {
    let raw = model.as_str().unwrap_or_default().to_lowercase();
    let trimmed = raw.strip_suffix("[1m]").unwrap_or(&raw);
    let normalized = crate::cache::normalize_model_id(trimmed);
    let normalized_lossless = LosslessString::from(normalized.as_str());
    let capabilities = anthropic_capabilities(&normalized_lossless);
    let haiku = capabilities.family == "haiku" || normalized.contains("haiku");
    let legacy_claude_3 = normalized.starts_with("claude-3-");
    let mut values = if haiku {
        if legacy_claude_3 {
            vec!["oauth-2025-04-20", "claude-code-20250219"]
        } else {
            vec![
                "oauth-2025-04-20",
                INTERLEAVED,
                "context-management-2025-06-27",
                "claude-code-20250219",
            ]
        }
    } else if legacy_claude_3 {
        vec!["claude-code-20250219", "oauth-2025-04-20"]
    } else {
        vec![
            "claude-code-20250219",
            "oauth-2025-04-20",
            INTERLEAVED,
            "context-management-2025-06-27",
        ]
    };
    let per_turn_control = matches!(
        normalized.as_str(),
        "claude-opus-5-5"
            | "claude-opus-5-6"
            | "claude-sonnet-5-5"
            | "claude-sonnet-5-6"
            | "claude-haiku-5-5"
            | "claude-fable-5-1"
            | "claude-fable-5-2"
            | "claude-mythos-5-2"
    );
    let mid_conv_tools = per_turn_control
        || match (
            capabilities.family,
            capabilities.generation,
            capabilities.minor,
        ) {
            ("opus", Some(4), Some(minor)) => minor >= 8,
            ("sonnet", Some(4), Some(minor)) => minor >= 7,
            ("sonnet", Some(5), Some(minor)) => minor >= 1,
            ("haiku", Some(4), Some(minor)) => minor >= 6,
            ("opus" | "haiku" | "fable" | "mythos", Some(generation), _) => generation >= 5,
            ("sonnet", Some(generation), _) => generation >= 6,
            _ => false,
        };
    if per_turn_control {
        values.push(PER_TURN_CONTROL);
    }
    if mid_conv_tools {
        values.push(MID_CONVERSATION_TOOL_CHANGES);
    }
    if !legacy_claude_3 {
        values.push("thinking-token-count-2026-05-13");
    }
    if supports_effort(&capabilities) {
        values.push("effort-2025-11-24");
    }
    merge_betas(
        values
            .into_iter()
            .chain(configured.split(','))
            .filter(|value| !excluded.contains(value.trim()) && value.trim() != LONG_CONTEXT),
    )
}

pub fn merge_betas<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    values
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .fold(Vec::new(), |mut values, value| {
            if !values.iter().any(|existing| existing == value) {
                values.push(value.to_owned());
            }
            values
        })
}

fn uuid() -> Result<String, Error> {
    let mut bytes = [0; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::invalid("Claude request identity unavailable"))?;
    bytes[6] = (bytes[6] & 15) | 64;
    bytes[8] = (bytes[8] & 63) | 128;
    Ok(bytes
        .iter()
        .enumerate()
        .map(|(index, byte)| {
            format!(
                "{}{byte:02x}",
                if matches!(index, 4 | 6 | 8 | 10) {
                    "-"
                } else {
                    ""
                }
            )
        })
        .collect())
}

fn fallback_session() -> Result<String, Error> {
    static SESSION: LazyLock<Result<String, Error>> = LazyLock::new(uuid);
    SESSION.clone()
}

pub fn headers(
    headers: HeaderMap,
    credentials: &Credentials,
    model: &LosslessString,
    settings: &Settings,
    excluded: &BTreeSet<String>,
) -> Result<HeaderMap, Error> {
    headers_for_body(headers, credentials, model, settings, excluded, false)
}

fn headers_for_body(
    mut headers: HeaderMap,
    credentials: &Credentials,
    model: &LosslessString,
    settings: &Settings,
    excluded: &BTreeSet<String>,
    one_hour_cache: bool,
) -> Result<HeaderMap, Error> {
    let betas = model_betas(model, &settings.beta_flags, excluded);
    let betas: Vec<_> = merge_betas(
        betas
            .iter()
            .map(String::as_str)
            .chain(one_hour_cache.then_some(EXTENDED_CACHE_TTL))
            .chain(
                headers
                    .get("anthropic-beta")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .split(','),
            ),
    )
    .into_iter()
    .filter(|beta| {
        !excluded.contains(beta)
            && beta != ADVISOR_TOOL
            && (beta != EXTENDED_CACHE_TTL || one_hour_cache)
    })
    .collect();
    let request_id = uuid()?;
    let session = ["x-ycoding-session", "x-session-id"]
        .iter()
        .find_map(|name| {
            headers
                .get(*name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        })
        .unwrap_or(fallback_session()?);
    for (name, value) in [
        ("anthropic-version", "2023-06-01".to_owned()),
        ("anthropic-beta", betas.join(",")),
        ("anthropic-dangerous-direct-browser-access", "true".into()),
        ("x-app", "cli".into()),
        ("user-agent", settings.user_agent.clone()),
        ("x-client-request-id", request_id),
        ("x-claude-code-session-id", session),
    ] {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_str(&value)
                .map_err(|_| Error::invalid("Invalid Claude request header"))?,
        );
    }
    for (name, value) in [
        (
            "x-stainless-arch",
            if cfg!(target_arch = "aarch64") {
                "arm64"
            } else if cfg!(target_arch = "x86_64") {
                "x64"
            } else {
                std::env::consts::ARCH
            },
        ),
        ("x-stainless-lang", "js"),
        (
            "x-stainless-os",
            if cfg!(target_os = "macos") {
                "MacOS"
            } else if cfg!(target_os = "windows") {
                "win32"
            } else {
                std::env::consts::OS
            },
        ),
        ("x-stainless-package-version", "0.128.0"),
        ("x-stainless-retry-count", "0"),
        ("x-stainless-runtime", "node"),
        ("x-stainless-runtime-version", CLAUDE_CODE_RUNTIME_VERSION),
        ("x-stainless-timeout", "600"),
    ] {
        if !headers.contains_key(name) {
            headers.insert(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
    }
    headers.remove("x-api-key");
    Auth::bearer(Credential::resolved(None, credentials.access_token.clone())).apply(Input {
        method: "POST",
        url: "",
        body: "",
        headers,
    })
}

fn has_one_hour_cache(value: &JsonValue) -> bool {
    match value {
        JsonValue::Array(values) => values.iter().any(has_one_hour_cache),
        JsonValue::Object(fields) => {
            get(value, "cache_control")
                .and_then(|control| get(control, "ttl"))
                .and_then(json::text)
                == Some("1h")
                || fields.iter().any(|(_, value)| has_one_hour_cache(value))
        }
        _ => false,
    }
}

fn request_session(request: &Request) -> Option<String> {
    ["x-ycoding-session", "x-session-id"]
        .iter()
        .find_map(|name| {
            request
                .http
                .headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
        })
}

pub(crate) fn binding_eligible(prepared: &Prepared) -> bool {
    match get(&prepared.wire_body, "thinking")
        .and_then(|thinking| get(thinking, "type"))
        .and_then(json::text)
    {
        Some("adaptive") => true,
        None => matches!(
            anthropic_capabilities(&prepared.request.model.id).adaptive_thinking,
            ThinkingMode::Default | ThinkingMode::Required
        ),
        _ => false,
    }
}

pub(crate) fn binding_rejected(error: &Error) -> bool {
    error.status == Some(400)
        && error
            .http
            .as_ref()
            .and_then(|http| http.body.as_ref())
            .and_then(|body| ycoding_schema::parse_json(body).ok())
            .and_then(|body| {
                get(&body, "error")
                    .and_then(|error| get(error, "message"))
                    .and_then(json::text)
                    .map(str::to_owned)
            })
            .is_some_and(|message| {
                message.contains("The block is bound to a different conversation")
            })
}

pub(crate) fn enable_binding(prepared: &mut Prepared) -> Result<(), Error> {
    let mut thinking = get(&prepared.wire_body, "thinking")
        .cloned()
        .unwrap_or_else(|| json::object([("type", s("adaptive"))]));
    json::set(
        &mut thinking,
        "block_binding",
        json::object([("prefix_mismatch_behavior", s("drop_block"))]),
    );
    json::set(&mut prepared.wire_body, "thinking", thinking);
    prepared.encoded_body = ycoding_schema::stringify_json(&prepared.wire_body);
    let existing = prepared
        .headers
        .get("anthropic-beta")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let betas = merge_betas(existing.split(',').chain(std::iter::once(THINKING_BINDING)));
    prepared.headers.insert(
        HeaderName::from_static("anthropic-beta"),
        HeaderValue::from_str(&betas.join(","))
            .map_err(|_| Error::invalid("Invalid Claude request header"))?,
    );
    Ok(())
}

fn latched_betas(
    key: &(String, String, String, bool),
    current: Vec<String>,
    excluded: &BTreeSet<String>,
) -> Vec<String> {
    const MAX_SESSION_BETAS: usize = 1024;
    type BetaKey = (String, String, String, bool);
    struct SessionBetas {
        entries: BTreeMap<BetaKey, Vec<String>>,
        order: std::collections::VecDeque<BetaKey>,
    }
    static SESSION_BETAS: LazyLock<std::sync::Mutex<SessionBetas>> = LazyLock::new(|| {
        std::sync::Mutex::new(SessionBetas {
            entries: BTreeMap::new(),
            order: std::collections::VecDeque::new(),
        })
    });
    let mut stored = SESSION_BETAS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let betas = stored.entries.get(key).cloned().unwrap_or(current);
    let betas: Vec<_> = betas
        .into_iter()
        .filter(|beta| !excluded.contains(beta))
        .collect();
    if !stored.entries.contains_key(key) {
        while stored.entries.len() >= MAX_SESSION_BETAS {
            let Some(oldest) = stored.order.pop_front() else {
                break;
            };
            stored.entries.remove(&oldest);
        }
        stored.order.push_back(key.clone());
    }
    stored.entries.insert(key.clone(), betas.clone());
    betas
}

pub fn billing_sample(text: &LosslessString) -> LosslessString {
    let units: Vec<_> = text.code_units().take(21).collect();
    LosslessString::from_utf16(
        [4, 7, 20]
            .map(|index| units.get(index).copied().unwrap_or(b'0' as u16))
            .to_vec(),
    )
}

pub fn transform_body(
    mut body: JsonValue,
    settings: &Settings,
    sample: Option<&LosslessString>,
) -> JsonValue {
    let messages = get(&body, "messages").and_then(json::array).unwrap_or(&[]);
    let text = messages
        .iter()
        .find(|message| {
            get(message, "role").and_then(json::text) == Some("user")
                && get(message, "isMeta").and_then(json::boolean) != Some(true)
        })
        .and_then(|message| get(message, "content"))
        .and_then(|content| {
            json::string(content).or_else(|| {
                json::array(content)?
                    .iter()
                    .find(|block| get(block, "type").and_then(json::text) == Some("text"))
                    .and_then(|block| get(block, "text"))
                    .and_then(json::string)
            })
        })
        .cloned()
        .unwrap_or_default();
    let sample = sample.cloned().unwrap_or_else(|| billing_sample(&text));
    let sample = String::from_utf16_lossy(&sample.code_units().collect::<Vec<_>>());
    let hash = digest::digest(
        &digest::SHA256,
        format!("59cf53e54c78{sample}{}", settings.version).as_bytes(),
    );
    let suffix = format!("{:02x}{:x}", hash.as_ref()[0], hash.as_ref()[1] >> 4);
    let mut system = vec![json::object([
        ("type", s("text")),
        (
            "text",
            s(format!(
                "{BILLING}: cc_version={}.{suffix}; cc_entrypoint={};",
                settings.version, settings.entrypoint
            )),
        ),
    ])];
    for entry in get(&body, "system").and_then(json::array).unwrap_or(&[]) {
        let text = get(entry, "text").and_then(json::string);
        if get(entry, "type").and_then(json::text) == Some("text")
            && text.is_some_and(|text| starts_with(text, BILLING))
        {
            continue;
        }
        if get(entry, "type").and_then(json::text) == Some("text")
            && let Some(text) =
                text.filter(|text| starts_with(text, IDENTITY) && text.len() > IDENTITY.len())
        {
            let mut identity = json::remove(entry, &["cache_control"]);
            json::set(&mut identity, "text", s(IDENTITY));
            system.push(identity);
            let rest = LosslessString::from_utf16(
                text.code_units()
                    .skip(IDENTITY.len())
                    .skip_while(|unit| *unit == 10)
                    .collect(),
            );
            if !rest.is_empty() {
                let mut remaining = entry.clone();
                json::set(&mut remaining, "text", s(rest));
                system.push(remaining);
            }
            continue;
        }
        system.push(entry.clone());
    }
    if !system
        .iter()
        .any(|entry| get(entry, "text").and_then(json::text) == Some(IDENTITY))
    {
        system.insert(
            1,
            json::object([("type", s("text")), ("text", s(IDENTITY))]),
        );
    }
    let kept: Vec<_> = system
        .iter()
        .filter(|entry| {
            get(entry, "text")
                .and_then(json::string)
                .is_some_and(|text| starts_with(text, BILLING) || starts_with(text, IDENTITY))
        })
        .cloned()
        .collect();
    let moved: Vec<_> = system
        .iter()
        .filter(|entry| {
            get(entry, "text")
                .and_then(json::string)
                .is_some_and(|text| !text.is_empty())
                && !kept.contains(entry)
        })
        .cloned()
        .collect();
    let mut messages = get(&body, "messages")
        .and_then(json::array)
        .unwrap_or(&[])
        .to_vec();
    if !moved.is_empty()
        && let Some(first) = messages
            .iter_mut()
            .find(|message| get(message, "role").and_then(json::text) == Some("user"))
    {
        let mut content = moved;
        match get(first, "content") {
            Some(JsonValue::String(text)) => content.push(json::object([
                ("type", s("text")),
                ("text", s(text.clone())),
            ])),
            Some(JsonValue::Array(blocks)) => content.extend(blocks.clone()),
            _ => {}
        }
        json::set(first, "content", JsonValue::Array(content));
        system = kept;
    }
    json::set(&mut body, "system", JsonValue::Array(system));
    if get(&body, "model")
        .and_then(json::string)
        .is_some_and(|model| {
            let raw = model.as_str().unwrap_or_default().to_lowercase();
            let normalized =
                crate::cache::normalize_model_id(raw.strip_suffix("[1m]").unwrap_or(&raw));
            raw.contains("haiku")
                && !supports_effort(&anthropic_capabilities(&LosslessString::from(
                    normalized.as_str(),
                )))
        })
    {
        for key in ["output_config", "thinking"] {
            if let Some(value) = get(&body, key) {
                let value = json::remove(value, &["effort"]);
                if matches!(&value, JsonValue::Object(fields) if fields.is_empty()) {
                    body = json::remove(&body, &[key]);
                } else {
                    json::set(&mut body, key, value);
                }
            }
        }
    }
    if let Some(tools) = get(&body, "tools").and_then(json::array) {
        let tools = tools
            .iter()
            .cloned()
            .map(|mut tool| {
                prefix_name(&mut tool);
                tool
            })
            .collect();
        json::set(&mut body, "tools", JsonValue::Array(tools));
    }
    for message in &mut messages {
        if let Some(blocks) = get(message, "content").and_then(json::array) {
            let blocks = blocks
                .iter()
                .cloned()
                .map(|mut block| {
                    if get(&block, "type").and_then(json::text) == Some("tool_use") {
                        prefix_name(&mut block);
                    }
                    block
                })
                .collect();
            json::set(message, "content", JsonValue::Array(blocks));
        }
    }
    if get(&body, "messages").is_some() {
        json::set(
            &mut body,
            "messages",
            JsonValue::Array(repair_pairs(messages)),
        );
    }
    body
}

fn prefix_name(value: &mut JsonValue) {
    if let Some(name) = get(value, "name")
        .and_then(json::string)
        .filter(|name| !name.is_empty())
    {
        let mut units = name.code_units();
        let first = units.next().unwrap_or_default();
        let capital = char::from_u32(first as u32)
            .map(|ch| {
                ch.to_uppercase()
                    .collect::<String>()
                    .encode_utf16()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| vec![first]);
        json::set(
            value,
            "name",
            s(LosslessString::from_utf16(
                "mcp_".encode_utf16().chain(capital).chain(units).collect(),
            )),
        );
    }
}

fn starts_with(text: &LosslessString, prefix: &str) -> bool {
    text.code_units()
        .take(prefix.encode_utf16().count())
        .eq(prefix.encode_utf16())
}

pub fn repair_pairs(messages: Vec<JsonValue>) -> Vec<JsonValue> {
    let mut uses = BTreeMap::new();
    let mut results = BTreeMap::new();
    for (index, message) in messages.iter().enumerate() {
        for block in get(message, "content").and_then(json::array).unwrap_or(&[]) {
            match get(block, "type").and_then(json::text) {
                Some("tool_use") => {
                    if let Some(id) = get(block, "id").and_then(json::string) {
                        uses.entry(id.clone()).or_insert(index);
                    }
                }
                Some("tool_result") => {
                    if let Some(id) = get(block, "tool_use_id").and_then(json::string) {
                        results.entry(id.clone()).or_insert(index);
                    }
                }
                _ => {}
            }
        }
    }
    let adjacent = |id: &LosslessString| {
        uses.get(id)
            .is_some_and(|index| results.get(id) == Some(&(index + 1)))
    };
    if uses.keys().chain(results.keys()).all(adjacent) {
        return messages;
    }
    let messages: Vec<_> = messages
        .into_iter()
        .enumerate()
        .filter_map(|(index, mut message)| {
            let Some(content) = get(&message, "content")
                .and_then(json::array)
                .filter(|content| !content.is_empty())
            else {
                return Some(message);
            };
            let content: Vec<_> = content
                .iter()
                .filter(|block| match get(block, "type").and_then(json::text) {
                    Some("tool_use") => get(block, "id")
                        .and_then(json::string)
                        .is_none_or(|id| adjacent(id) && uses.get(id) == Some(&index)),
                    Some("tool_result") => get(block, "tool_use_id")
                        .and_then(json::string)
                        .is_none_or(|id| adjacent(id) && results.get(id) == Some(&index)),
                    _ => true,
                })
                .cloned()
                .collect();
            if content.is_empty() {
                return None;
            }
            json::set(&mut message, "content", JsonValue::Array(content));
            Some(message)
        })
        .collect();
    crate::anthropic::place_repaired_system(messages)
}

struct Parser(Box<dyn StreamParser>);
impl StreamParser for Parser {
    fn push(&mut self, event: &JsonValue) -> Result<Vec<Event>, Error> {
        let mut event = event.clone();
        restore_names(&mut event);
        self.0.push(&event)
    }
    fn finish(&mut self) -> Result<Vec<Event>, Error> {
        self.0.finish()
    }
    fn reported_usage(&self) -> Option<Usage> {
        self.0.reported_usage()
    }
}
fn restore_names(value: &mut JsonValue) {
    match value {
        JsonValue::Object(fields) => {
            if let Some(JsonValue::String(name)) = fields.get(&"name".into())
                && let Some(name) = name
                    .as_str()
                    .and_then(|name| name.strip_prefix("mcp_"))
                    .filter(|name| !name.is_empty())
            {
                let mut chars = name.chars();
                let first = chars
                    .next()
                    .map(|ch| ch.to_lowercase().collect::<String>())
                    .unwrap_or_default();
                fields.insert("name".into(), s(format!("{first}{}", chars.as_str())));
            }
            let entries: Vec<_> = fields.iter().cloned().collect();
            for (key, mut value) in entries {
                restore_names(&mut value);
                fields.insert(key, value);
            }
        }
        JsonValue::Array(values) => values.iter_mut().for_each(restore_names),
        _ => {}
    }
}

pub struct ClaudeCode {
    account: Arc<dyn Account>,
    settings: Settings,
}
pub fn route(account: Arc<dyn Account>, settings: Settings) -> Route {
    let mut route = Route::anthropic();
    route.protocol = Arc::new(ClaudeCode { account, settings });
    route
}
impl Protocol for ClaudeCode {
    fn id(&self) -> &'static str {
        "anthropic-messages"
    }
    fn lower(&self, request: &Request) -> Result<JsonValue, Error> {
        crate::anthropic::lower(request)
    }
    fn wire_body(&self, request: &Request, body: JsonValue) -> Result<JsonValue, Error> {
        let session = request_session(request);
        let sample = session
            .as_deref()
            .and_then(|session| self.account.billing_sample(session));
        let mut body = transform_body(body, &self.settings, sample.as_ref());
        if let Some(source) = self.account.profile_source() {
            let session = match session {
                Some(session) => session,
                None => fallback_session()?,
            };
            let device = digest::digest(
                &digest::SHA256,
                format!("ycoding-claude-code-device:{source}").as_bytes(),
            );
            let device: String = device
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let identity = format!(
                "{{\"device_id\":{},\"account_uuid\":\"\",\"session_id\":{},\"cc_entrypoint\":{}}}",
                ycoding_schema::stringify_json(&s(device)),
                ycoding_schema::stringify_json(&s(session)),
                ycoding_schema::stringify_json(&s(self.settings.entrypoint.as_str())),
            );
            let mut metadata = get(&body, "metadata")
                .filter(|value| matches!(value, JsonValue::Object(_)))
                .cloned()
                .unwrap_or_else(json::empty);
            json::set(&mut metadata, "user_id", s(identity));
            json::set(&mut body, "metadata", metadata);
        }
        Ok(body)
    }
    fn parser(&self, request: &Request) -> Box<dyn StreamParser> {
        Box::new(Parser(AnthropicMessages.parser(request)))
    }
    fn terminal(&self, event: &JsonValue) -> bool {
        AnthropicMessages.terminal(event)
    }
    fn dispatch<'a>(
        &'a self,
        executor: &'a Executor,
        prepared: &'a mut Prepared,
    ) -> Pin<Box<dyn Future<Output = Result<cyper::Response, Error>> + Send + 'a>> {
        Box::pin(async move {
            if prepared.url.path() == "/v1/messages"
                && !prepared.url.query_pairs().any(|(name, _)| name == "beta")
            {
                prepared.url.query_pairs_mut().append_pair("beta", "true");
            }
            let mut current = self.account.resolve(false).await?;
            let original = prepared.headers.clone();
            let mut excluded = BTreeSet::new();
            let mut refreshed = false;
            let session = request_session(&prepared.request);
            let eligible = binding_eligible(prepared);
            let mut binding = if eligible {
                match session.as_deref() {
                    Some(session) => self.account.binding_recovery(
                        session,
                        &prepared.request.model.provider.0,
                        &prepared.request.model.id,
                    )?,
                    None => false,
                }
            } else {
                false
            };
            let one_hour_cache = has_one_hour_cache(&prepared.wire_body);
            let beta_key = self.account.profile_source().map(|source| {
                (
                    source,
                    request_session(&prepared.request)
                        .unwrap_or_else(|| fallback_session().unwrap_or_default()),
                    prepared
                        .request
                        .model
                        .id
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    one_hour_cache,
                )
            });
            loop {
                prepared.headers = headers_for_body(
                    original.clone(),
                    &current,
                    &prepared.request.model.id,
                    &self.settings,
                    &excluded,
                    one_hour_cache,
                )?;
                if let Some(key) = &beta_key {
                    let current: Vec<_> = prepared
                        .headers
                        .get("anthropic-beta")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .split(',')
                        .map(str::to_owned)
                        .collect();
                    let betas = latched_betas(key, current, &excluded);
                    prepared.headers.insert(
                        HeaderName::from_static("anthropic-beta"),
                        HeaderValue::from_str(&betas.join(","))
                            .map_err(|_| Error::invalid("Invalid Claude request header"))?,
                    );
                }
                if binding {
                    enable_binding(prepared)?;
                }
                let result = executor.execute(prepared).await;
                if let Err(error) = &result {
                    if eligible && !binding && binding_rejected(error) {
                        if let Some(session) = session.as_deref() {
                            self.account
                                .remember_binding(
                                    session,
                                    &prepared.request.model.provider.0,
                                    &prepared.request.model.id,
                                )
                                .await?;
                        }
                        binding = true;
                        continue;
                    }
                    if error.status == Some(401) && !refreshed {
                        refreshed = true;
                        if let Ok(next) = self.account.resolve(true).await
                            && next.access_token.expose() != current.access_token.expose()
                        {
                            self.event("credential-rotated", None);
                            current = next;
                            continue;
                        }
                        self.observe_error(error, &current);
                        return result;
                    }
                    let rejected = (matches!(error.status, Some(400 | 429))
                        && error
                            .http
                            .as_ref()
                            .and_then(|http| http.body.as_ref())
                            .is_some_and(|body| {
                                [
                                    "Extra usage is required for long context requests",
                                    "long context beta is not yet available",
                                    "You're out of extra usage",
                                ]
                                .iter()
                                .any(|text| body.contains(text))
                            }))
                    .then(|| {
                        let active: Vec<_> = prepared
                            .headers
                            .get("anthropic-beta")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .split(',')
                            .collect();
                        [LONG_CONTEXT, INTERLEAVED]
                            .into_iter()
                            .find(|beta| active.contains(beta))
                    })
                    .flatten();
                    if let Some(beta) = rejected {
                        excluded.insert(beta.into());
                        self.event("beta-excluded", Some(beta));
                        current = self.account.resolve(false).await?;
                        continue;
                    }
                    self.observe_error(error, &current);
                    return result;
                }
                if let Ok(response) = &result {
                    self.observe(
                        response.headers(),
                        Some(response.status().as_u16()),
                        &current,
                    );
                }
                return result;
            }
        })
    }
}
impl ClaudeCode {
    fn event(&self, event: &'static str, beta: Option<&'static str>) {
        tracing::debug!(event, beta, "Claude account request");
        let Some(file) = &self.settings.debug_file else {
            return;
        };
        let write = || -> Result<(), std::io::Error> {
            use std::io::Write;
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
                #[cfg(target_os = "macos")]
                options.custom_flags(0x100);
                #[cfg(target_os = "linux")]
                options.custom_flags(0x20000);
            }
            let mut file = options.open(file)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let data = beta.map_or_else(
                || serde_json::json!({}),
                |beta| serde_json::json!({"beta":beta}),
            );
            writeln!(
                file,
                "{}",
                serde_json::json!({"time":time,"event":event,"data":data})
            )
        };
        if write().is_err() {
            tracing::debug!(event = "debug-write-failed", "Claude account request");
        }
    }
    fn observe_error(&self, error: &Error, credentials: &Credentials) {
        if let Some(http) = &error.http
            && let Ok(headers) = crate::route::request_headers(http.response_headers.iter())
        {
            self.observe(&headers, error.status, credentials);
        }
    }
    fn observe(&self, headers: &HeaderMap, status: Option<u16>, credentials: &Credentials) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        match normalize_headers(
            headers,
            credentials.subscription_type.as_deref(),
            now,
            status,
        ) {
            Ok(observation) if !observation.windows.is_empty() => {
                if self.account.observe(observation).is_err() {
                    self.event("response-observer-failed", None);
                }
            }
            Err(_) => self.event("response-observer-failed", None),
            _ => {}
        }
    }
}

pub fn normalize_headers(
    headers: &HeaderMap,
    subscription: Option<&str>,
    now: i64,
    status: Option<u16>,
) -> Result<Observation, Error> {
    let mut windows = Vec::new();
    let mut lanes = vec![
        (
            "five-hour".to_owned(),
            "5-hour".to_owned(),
            "anthropic-ratelimit-unified-5h".to_owned(),
            Some(18_000),
        ),
        (
            "seven-day".to_owned(),
            "Weekly".to_owned(),
            "anthropic-ratelimit-unified-7d".to_owned(),
            Some(604_800),
        ),
        (
            "overage".to_owned(),
            "Extra usage".to_owned(),
            "anthropic-ratelimit-unified-overage".to_owned(),
            None,
        ),
    ];
    let scopes = headers
        .keys()
        .filter_map(|name| {
            let suffix = name
                .as_str()
                .strip_prefix("anthropic-ratelimit-unified-7d-")?;
            let (scope, field) = suffix.rsplit_once('-')?;
            (matches!(
                field,
                "utilization" | "limit" | "remaining" | "reset" | "status"
            ) && !scope.is_empty()
                && scope
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'))
            .then_some(scope)
        })
        .collect::<BTreeSet<_>>();
    for scope in scopes {
        let label = format!("{}{} weekly", scope[..1].to_ascii_uppercase(), &scope[1..]);
        lanes.push((
            format!("seven-day-{scope}"),
            label,
            format!("anthropic-ratelimit-unified-7d-{scope}"),
            Some(604_800),
        ));
    }
    lanes.push((
        "unified".to_owned(),
        "Subscription".to_owned(),
        "anthropic-ratelimit-unified".to_owned(),
        None,
    ));
    for (id, label, prefix, period) in lanes {
        let number = |key: &str| -> Result<Option<f64>, Error> {
            headers
                .get(key)
                .map(|value| {
                    value
                        .to_str()
                        .ok()
                        .filter(|value| !value.trim().is_empty())
                        .and_then(|value| value.trim().parse::<f64>().ok())
                        .filter(|value| value.is_finite() && *value >= 0.0)
                        .ok_or_else(|| Error::output("Invalid Claude usage headers"))
                })
                .transpose()
        };
        let status_header = format!("{prefix}-status");
        let reset_header = format!("{prefix}-reset");
        let reported_status = headers.get(status_header.as_str());
        let rejected = reported_status.and_then(|value| value.to_str().ok()) == Some("rejected")
            || (id == "unified"
                && status == Some(429)
                && reported_status.is_none()
                && headers.contains_key(reset_header.as_str()));
        let used = if rejected {
            Some(100.0)
        } else if let Some(value) = number(&format!("{prefix}-utilization"))? {
            if value > 100.0 {
                return Err(Error::output("Invalid Claude usage headers"));
            }
            Some(if value <= 1.0 { value * 100.0 } else { value })
        } else {
            match (
                number(&format!("{prefix}-limit"))?,
                number(&format!("{prefix}-remaining"))?,
            ) {
                (Some(limit), Some(remaining)) => {
                    if limit <= 0.0 || remaining > limit {
                        return Err(Error::output("Invalid Claude usage headers"));
                    }
                    Some((limit - remaining) / limit * 100.0)
                }
                _ => None,
            }
        };
        let Some(used) = used else {
            continue;
        };
        let reset_at = headers
            .get(reset_header.as_str())
            .map(|value| {
                let raw = value
                    .to_str()
                    .map_err(|_| Error::output("Invalid Claude usage headers"))?;
                if raw.is_empty() {
                    return Ok(None);
                }
                let numeric = raw.parse::<f64>().ok();
                if numeric.is_some_and(|value| !value.is_finite() || value < 0.0) {
                    return Err(Error::output("Invalid Claude usage headers"));
                }
                let millis = numeric
                    .map(|value| {
                        if value < 10_000_000_000.0 {
                            value * 1000.0
                        } else {
                            value
                        }
                    })
                    .or_else(|| http_date(raw));
                millis
                    .map(|value| {
                        NonNegativeInt::new(value.trunc() as i64)
                            .map(Some)
                            .map_err(|_| Error::output("Invalid Claude usage headers"))
                    })
                    .unwrap_or_else(|| Err(Error::output("Invalid Claude usage headers")))
            })
            .transpose()?
            .flatten();
        windows.push(ycoding_schema::provider_usage::Window {
            id: id.into(),
            label: label.into(),
            group: None,
            unit: "percent".into(),
            used: Some((used * 100.0).round() / 100.0),
            limit: None,
            remaining: None,
            unlimited: None,
            reset_at,
            period_seconds: period.and_then(|seconds| NonNegativeInt::new(seconds).ok()),
        });
    }
    let label = match subscription
        .map(str::trim)
        .map(str::to_lowercase)
        .as_deref()
    {
        Some("pro") => "Claude Pro",
        Some("max") => "Claude Max",
        _ => "Claude",
    };
    Ok(Observation {
        provider_id: provider::Id("anthropic".into()),
        label: label.into(),
        source: "response_headers".into(),
        stability: "observed".into(),
        observed_at: NonNegativeInt::new(now.max(0))
            .map_err(|_| Error::output("Invalid Claude observation time"))?,
        windows,
    })
}

fn http_date(raw: &str) -> Option<f64> {
    crate::provider_error::retry_after_ms(&BTreeMap::from([("retry-after".into(), raw.into())]), 0)
}

#[cfg(test)]
mod tests {
    use super::Settings;

    #[test]
    fn defaults_to_claude_code_2_1_358() {
        let previous = std::env::var_os("ANTHROPIC_CLI_VERSION");
        unsafe { std::env::remove_var("ANTHROPIC_CLI_VERSION") };
        let settings = Settings::default();
        match previous {
            Some(value) => unsafe { std::env::set_var("ANTHROPIC_CLI_VERSION", value) },
            None => unsafe { std::env::remove_var("ANTHROPIC_CLI_VERSION") },
        }
        assert_eq!(settings.version, "2.1.358");
        assert_eq!(
            settings.user_agent,
            "claude-cli/2.1.358 (external, sdk-cli)"
        );
    }
}
