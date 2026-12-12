use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use ycoding_ai::{
    Error,
    provider_error::{AuthenticationKind, Reason},
};

pub(super) const CACHE_CREATION_BUCKETS: [&str; 2] =
    ["ephemeral_5m_input_tokens", "ephemeral_1h_input_tokens"];
pub(super) const MAX_TOKEN_COUNT: u64 = (1 << 53) - 1;

pub(super) fn invalid() -> Error {
    Error::output("Claude Code did not return a consistent response stream")
}

pub(super) struct Call {
    message_id: String,
    pub name: String,
    pub input: Value,
    pub fragments: Vec<String>,
    confirmed: bool,
}

struct Block {
    kind: &'static str,
    id: String,
    value: String,
    initial: Value,
    fragments: Vec<String>,
    received: bool,
    closed: bool,
}

struct Message {
    id: String,
    blocks: BTreeMap<u64, Block>,
    usage: serde_json::Map<String, Value>,
    thinking_tokens: Option<u64>,
    stop: Option<String>,
    streamed: bool,
}

#[derive(Default)]
pub(super) struct Stream {
    message: Option<Message>,
    completed: BTreeSet<String>,
    replay: bool,
    calls: BTreeMap<String, Call>,
    call_order: Vec<String>,
    text: String,
    usage: BTreeMap<String, u64>,
    cache_creation: BTreeMap<&'static str, u64>,
    thinking_tokens: Option<u64>,
    thinking_unreported: bool,
    context_used: Option<u64>,
    earlier_output: u64,
    earlier_output_unreported: bool,
    output_unreported: bool,
    stop: Option<String>,
    initialized: bool,
    result: bool,
}

impl Stream {
    pub fn new(initialized: bool) -> Self {
        Self {
            initialized,
            ..Self::default()
        }
    }

    pub fn raw(
        &mut self,
        frame: &Value,
        model: &str,
        version: &str,
        tools: &BTreeMap<String, String>,
    ) -> Result<Vec<Value>, Error> {
        let mut output = Vec::new();
        if self.result {
            return Err(invalid());
        }
        if !frame["parent_tool_use_id"].is_null() {
            return Err(invalid());
        }
        match frame["type"].as_str() {
            Some("system") => match frame["subtype"].as_str() {
                Some("init") => {
                    if frame["model"] != model || frame["claude_code_version"] != version {
                        return Err(Error::output(
                            "Claude Code changed the selected model or executable",
                        ));
                    }
                    if frame["apiKeySource"] != "none" {
                        return Err(Error::output(
                            "Claude Code did not use the selected subscription",
                        ));
                    }
                    if frame["permissionMode"] != "default" {
                        return Err(Error::output(
                            "Claude Code changed its tool permission mode",
                        ));
                    }
                    if !frame["tools"].as_array().is_some_and(|names| {
                        names
                            .iter()
                            .all(|name| name.as_str().is_some_and(|name| tools.contains_key(name)))
                    }) {
                        return Err(Error::output(
                            "Claude Code enabled tools outside the YCoding registry",
                        ));
                    }
                    self.initialized = true;
                }
                Some(
                    "model_refusal_fallback"
                    | "model_fallback"
                    | "model_consent_fallback"
                    | "model_changed",
                ) => {
                    return Err(Error::output("Claude Code changed the selected model"));
                }
                _ => {}
            },
            Some("stream_event") if self.initialized => {
                let event = &frame["event"];
                match event["type"].as_str() {
                    Some("ping") => {}
                    Some("error") => return Err(provider_error(event)),
                    Some("message_start") => {
                        self.verify_model(&event["message"], model)?;
                        let id = required(&event["message"], "id")?;
                        self.replay = self.completed.contains(id);
                        if !self.replay {
                            self.settle(tools, &mut output)?;
                            self.message = Some(Message::new(id, &event["message"], true));
                        }
                    }
                    _ if self.replay => {}
                    Some("message_stop") => {
                        if self.message.is_none() {
                            return Err(invalid());
                        }
                        self.settle(tools, &mut output)?;
                    }
                    _ => self.message.as_mut().ok_or_else(invalid)?.delta(
                        event,
                        tools,
                        &mut output,
                    )?,
                }
            }
            Some("assistant") if self.initialized => {
                if !frame["error"].is_null() || frame["is_api_error_message"] == true {
                    return Err(provider_error(frame));
                }
                if frame["aborted"] == true {
                    return Err(invalid());
                }
                let receipt = &frame["message"];
                self.verify_model(receipt, model)?;
                let id = required(receipt, "id")?;
                if self.completed.contains(id) {
                    self.reconcile_late_calls(receipt, tools)?;
                } else {
                    if self
                        .message
                        .as_ref()
                        .is_some_and(|message| message.id != id)
                    {
                        self.settle(tools, &mut output)?;
                    }
                    self.message
                        .get_or_insert_with(|| Message::new(id, receipt, false))
                        .aggregate(receipt, tools, &mut output)?;
                    if self.message.as_ref().is_some_and(|message| {
                        !message.streamed && message.stop.as_deref() == Some("tool_use")
                    }) {
                        self.settle(tools, &mut output)?;
                    }
                }
            }
            Some("result") if self.initialized => {
                if frame["subtype"] != "success" || frame["is_error"] != false {
                    return Err(provider_error(frame));
                }
                if let Some(message) = &mut self.message
                    && !message.streamed
                    && !self.earlier_output_unreported
                    && !self.output_unreported
                    && let Some(output) = frame["usage"]["output_tokens"]
                        .as_u64()
                        .filter(|total| *total <= MAX_TOKEN_COUNT)
                        .and_then(|total| total.checked_sub(self.earlier_output))
                        .and_then(|remaining| {
                            remaining.checked_sub(
                                self.usage.get("output_tokens").copied().unwrap_or_default(),
                            )
                        })
                {
                    message.usage.insert("output_tokens".into(), json!(output));
                    message.thinking_tokens = message
                        .usage
                        .get("output_tokens_details")
                        .and_then(|details| details["thinking_tokens"].as_u64())
                        .filter(|thinking| *thinking <= output);
                }
                self.settle(tools, &mut output)?;
                if self.completed.is_empty() {
                    return Err(invalid());
                }
                if self.output_unreported {
                    let observed = self.usage.remove("output_tokens").unwrap_or_default();
                    if !self.earlier_output_unreported
                        && let Some(remaining) = frame["usage"]["output_tokens"]
                            .as_u64()
                            .and_then(|total| total.checked_sub(self.earlier_output))
                        && remaining >= observed
                    {
                        self.usage.insert("output_tokens".into(), remaining);
                    }
                }
                self.result = true;
            }
            _ => return Err(invalid()),
        }
        Ok(output)
    }

    fn verify_model(&self, message: &Value, expected: &str) -> Result<(), Error> {
        if message["model"] != expected {
            return Err(Error::output("Claude Code changed the selected model"));
        }
        Ok(())
    }

    fn reconcile_late_calls(
        &mut self,
        receipt: &Value,
        tools: &BTreeMap<String, String>,
    ) -> Result<(), Error> {
        let message_id = required(receipt, "id")?;
        for part in receipt["content"].as_array().ok_or_else(invalid)? {
            if part["type"] != "tool_use" {
                continue;
            }
            let id = required(part, "id")?;
            let Some(call) = self.calls.get_mut(id) else {
                continue;
            };
            if call.message_id != message_id
                || tools.get(required(part, "name")?) != Some(&call.name)
                || !part["input"].is_object()
            {
                return Err(invalid());
            }
            if !call.confirmed {
                call.input = part["input"].clone();
                call.confirmed = true;
            } else if call.input != part["input"] {
                return Err(invalid());
            }
        }
        Ok(())
    }

    fn settle(
        &mut self,
        tools: &BTreeMap<String, String>,
        output: &mut Vec<Value>,
    ) -> Result<(), Error> {
        let Some(message) = self.message.take() else {
            return Ok(());
        };
        if message.streamed && message.blocks.values().any(|block| !block.closed) {
            return Err(invalid());
        }
        for (_, mut block) in message.blocks {
            match block.kind {
                "text" => {
                    block.close(output);
                    self.text.push_str(&block.value);
                }
                "reasoning" => block.close(output),
                "tool" => {
                    let provider = required(&block.initial, "name")?;
                    let name = tools.get(provider).ok_or_else(invalid)?.clone();
                    let input = if block.fragments.is_empty() {
                        block
                            .initial
                            .get("input")
                            .cloned()
                            .unwrap_or_else(|| json!({}))
                    } else {
                        let parsed: Value = serde_json::from_str(&block.fragments.concat())
                            .map_err(|_| invalid())?;
                        if block.received && block.initial["input"] != parsed {
                            return Err(invalid());
                        }
                        parsed
                    };
                    let confirmed = block.received
                        || !block.fragments.is_empty()
                        || input.as_object().is_some_and(|input| !input.is_empty());
                    let id = block.id;
                    if !input.is_object()
                        || self
                            .calls
                            .insert(
                                id.clone(),
                                Call {
                                    message_id: message.id.clone(),
                                    name,
                                    input,
                                    fragments: block.fragments,
                                    confirmed,
                                },
                            )
                            .is_some()
                    {
                        return Err(invalid());
                    }
                    self.call_order.push(id);
                }
                _ => {}
            }
        }
        self.output_unreported |= message
            .usage
            .get("output_tokens")
            .and_then(Value::as_u64)
            .is_none();
        self.thinking_unreported |= message.thinking_tokens.is_none();
        if let Some(tokens) = message.thinking_tokens {
            self.thinking_tokens = Some(
                self.thinking_tokens
                    .unwrap_or_default()
                    .checked_add(tokens)
                    .ok_or_else(invalid)?,
            );
        }
        let optional = |key: &str| match message.usage.get(key) {
            None | Some(Value::Null) => Some(0),
            Some(value) => value.as_u64(),
        };
        self.context_used = message
            .usage
            .get("input_tokens")
            .and_then(Value::as_u64)
            .zip(message.usage.get("output_tokens").and_then(Value::as_u64))
            .and_then(|(input, output)| {
                input
                    .checked_add(optional("cache_read_input_tokens")?)?
                    .checked_add(optional("cache_creation_input_tokens")?)?
                    .checked_add(output)
            });
        for (key, value) in message.usage {
            if key == "cache_creation" {
                for bucket in CACHE_CREATION_BUCKETS {
                    if let Some(count) = value[bucket].as_u64().filter(|&n| n <= MAX_TOKEN_COUNT) {
                        let total = self.cache_creation.entry(bucket).or_default();
                        *total = total.checked_add(count).ok_or_else(invalid)?;
                    }
                }
            } else if let Some(value) = value.as_u64() {
                let total = self.usage.entry(key).or_default();
                *total = total.checked_add(value).ok_or_else(invalid)?;
            }
        }
        self.stop = message.stop;
        self.completed.insert(message.id);
        Ok(())
    }

    pub fn matches(
        &self,
        id: &str,
        provider_name: &str,
        input: &Value,
        tools: &BTreeMap<String, String>,
    ) -> bool {
        self.calls.get(id).is_some_and(|call| {
            call.confirmed && tools.get(provider_name) == Some(&call.name) && &call.input == input
        })
    }

    pub fn knows_call(&self, id: &str) -> bool {
        self.calls.get(id).is_some_and(|call| call.confirmed)
    }

    pub fn pending_tool_ids(&self) -> Vec<String> {
        if self.message.is_some() {
            return Vec::new();
        }
        self.call_order
            .iter()
            .filter(|id| self.calls.contains_key(*id))
            .cloned()
            .collect()
    }

    pub fn admit_batch(
        &mut self,
        calls: &[(&str, &str, &Value)],
        tools: &BTreeMap<String, String>,
    ) -> Result<Vec<Value>, Error> {
        if calls.is_empty() {
            return Err(invalid());
        }
        let mut seen = BTreeSet::new();
        for &(id, provider_name, input) in calls {
            if !seen.insert(id) || !self.matches(id, provider_name, input, tools) {
                return Err(Error::output(
                    "Claude Code tool request did not match its streamed tool call",
                ));
            }
        }
        let mut output = Vec::new();
        let mut terminal_calls = Vec::with_capacity(calls.len());
        for &(id, _, _) in calls {
            let call = self.calls.remove(id).ok_or_else(invalid)?;
            self.call_order.retain(|item| item != id);
            let name = call.name;
            output.push(json!({"kind":"tool-start","id":id,"name":name}));
            output.extend(
                call.fragments
                    .into_iter()
                    .map(|delta| json!({"kind":"tool-delta","id":id,"name":name,"delta":delta})),
            );
            output.push(json!({"kind":"tool-end","id":id,"name":name}));
            terminal_calls.push(json!({"id":id,"name":name,"input":call.input}));
        }
        if std::mem::take(&mut self.output_unreported) {
            self.usage.remove("output_tokens");
            self.earlier_output_unreported = true;
        } else if let Some(tokens) = self.usage.get("output_tokens") {
            self.earlier_output = self
                .earlier_output
                .checked_add(*tokens)
                .ok_or_else(invalid)?;
        }
        let usage = self.take_usage();
        output.push(json!({
            "stop": "tool_use",
            "text": std::mem::take(&mut self.text),
            "usage": usage,
            "contextUsed": self.context_used.take(),
            "calls": terminal_calls,
        }));
        Ok(output)
    }

    #[cfg(test)]
    pub fn admit(
        &mut self,
        id: &str,
        provider_name: &str,
        input: &Value,
        tools: &BTreeMap<String, String>,
    ) -> Result<Vec<Value>, Error> {
        self.admit_batch(&[(id, provider_name, input)], tools)
    }

    fn take_usage(&mut self) -> Value {
        let mut usage = json!(std::mem::take(&mut self.usage));
        let creation = std::mem::take(&mut self.cache_creation);
        if !creation.is_empty() {
            usage["cache_creation"] = json!(creation);
        }
        let incomplete = std::mem::take(&mut self.thinking_unreported);
        if let Some(tokens) = self.thinking_tokens.take() {
            usage["output_tokens_details"] = json!({"thinking_tokens":tokens});
            if incomplete {
                usage["output_may_include_unreported_reasoning"] = json!(true);
            }
        }
        usage
    }

    pub fn finish(mut self, reason: &str) -> Result<Value, Error> {
        if !self.result || self.message.is_some() {
            return Err(invalid());
        }
        let stop = match (reason, self.stop.as_deref()) {
            ("max_tokens", None | Some("max_tokens")) | ("end_turn", Some("max_tokens")) => {
                "max_tokens"
            }
            ("end_turn", Some("stop_sequence")) => "stop_sequence",
            ("end_turn", None | Some("end_turn")) => "end_turn",
            _ => return Err(invalid()),
        };
        let usage = self.take_usage();
        Ok(
            json!({"stop":stop,"text":self.text,"usage":usage,"contextUsed":self.context_used,"calls":[]}),
        )
    }
}

fn provider_error(message: &Value) -> Error {
    let status = message["api_error_status"].as_u64();
    let status_u16 = status
        .filter(|status| (100..=599).contains(status))
        .map(|status| status as u16);
    let kind = message["error"]
        .as_str()
        .or_else(|| message["error"]["type"].as_str());
    let build =
        |reason: Reason, text: &str, code: Option<&str>, auth_kind: Option<AuthenticationKind>| {
            let mut error = Error::new(reason, text);
            error.status = status_u16;
            error.code = code.map(str::to_owned);
            error.authentication_kind = auth_kind;
            error
        };
    match (kind, status) {
        (
            Some(
                code
                @ ("authentication_failed" | "cloud_credential_error" | "authentication_error"),
            ),
            _,
        ) => build(
            Reason::Authentication,
            "Claude Code subscription authentication failed",
            Some(code),
            Some(AuthenticationKind::Invalid),
        ),
        (_, Some(401)) => build(
            Reason::Authentication,
            "Claude Code subscription authentication failed",
            None,
            Some(AuthenticationKind::Invalid),
        ),
        (Some(code @ "billing_error"), _) => build(
            Reason::QuotaExceeded,
            "The selected subscription cannot run this request",
            Some(code),
            None,
        ),
        (_, Some(402)) => build(
            Reason::QuotaExceeded,
            "The selected subscription cannot run this request",
            None,
            None,
        ),
        (
            Some(
                code @ ("oauth_org_not_allowed"
                | "account_on_hold"
                | "verification_required"
                | "permission_error"),
            ),
            _,
        ) => build(
            Reason::Authentication,
            "The selected subscription cannot run this request",
            Some(code),
            Some(AuthenticationKind::InsufficientPermissions),
        ),
        (_, Some(403)) => build(
            Reason::Authentication,
            "The selected subscription cannot run this request",
            None,
            Some(AuthenticationKind::InsufficientPermissions),
        ),
        (Some(code @ ("model_not_found" | "not_found_error")), _) => build(
            Reason::InvalidRequest,
            "The selected Claude model is unavailable on this subscription",
            Some(code),
            None,
        ),
        (_, Some(404)) => build(
            Reason::InvalidRequest,
            "The selected Claude model is unavailable on this subscription",
            None,
            None,
        ),
        (Some(code @ ("rate_limit" | "rate_limit_error")), _) => build(
            Reason::RateLimit,
            "The selected Claude subscription reached a usage limit",
            Some(code),
            None,
        ),
        (_, Some(429)) => build(
            Reason::RateLimit,
            "The selected Claude subscription reached a usage limit",
            None,
            None,
        ),
        (
            Some(
                code @ ("overloaded" | "server_error" | "overloaded_error" | "api_error"
                | "timeout_error"),
            ),
            _,
        ) => build(
            Reason::ProviderInternal,
            "The Claude service could not complete the request",
            Some(code),
            None,
        ),
        (_, Some(500..=599)) => build(
            Reason::ProviderInternal,
            "The Claude service could not complete the request",
            None,
            None,
        ),
        _ if message["api_error"] == "effort_requires_thinking" => build(
            Reason::InvalidRequest,
            "The selected Claude effort requires thinking",
            Some("effort_requires_thinking"),
            None,
        ),
        _ if message["api_error"] == "prompt_too_long"
            || message["terminal_reason"] == "prompt_too_long" =>
        {
            let mut error = build(
                Reason::InvalidRequest,
                "The Claude service rejected the request's context length",
                Some("prompt_too_long"),
                None,
            );
            error.context_overflow = true;
            error
        }
        (Some("invalid_request" | "invalid_request_error" | "request_too_large"), _)
        | (_, Some(400 | 413 | 422)) => invalid_request(message, status),
        _ if message["api_error_type"] == "invalid_request_error" => {
            invalid_request(message, status)
        }
        _ if message["terminal_reason"] == "turn_setup_failed" => build(
            Reason::InvalidProviderOutput,
            "Claude Code did not finish preparing the turn",
            Some("turn_setup_failed"),
            None,
        ),
        _ => build(
            Reason::InvalidProviderOutput,
            "Claude Code returned an unsuccessful turn",
            None,
            None,
        ),
    }
}

fn invalid_request(message: &Value, status: Option<u64>) -> Error {
    let status = status.filter(|status| (100..=599).contains(status));
    let field = rejected_field(message, status);
    let reason = match field {
        Some("thinking.budget_tokens" | "thinking.enabled.budget_tokens" | "thinking") => {
            "The Claude service rejected the thinking configuration"
        }
        Some("max_tokens") => "The Claude service rejected the output token budget",
        Some("model") => "The Claude service rejected the request's model field",
        Some("metadata") => "The Claude service rejected the request metadata",
        Some("system") => "The Claude service rejected the system prompt field",
        Some("output_config") => "The Claude service rejected the output configuration",
        Some("messages") => "The Claude service rejected the request messages",
        Some("anthropic-beta") => "The Claude service rejected the beta header",
        Some("tools[].custom.input_schema") => "The Claude service rejected a tool input schema",
        Some("extra_usage") => {
            "The selected Claude subscription requires Anthropic extra usage for third-party harness requests"
        }
        _ => "The Claude service rejected the request as invalid",
    };
    // Preserve legacy phrasing for thinking.enabled.budget_tokens/thinking.budget_tokens callers.
    let reason = match field {
        Some("thinking.budget_tokens" | "thinking.enabled.budget_tokens") => {
            "The Claude service rejected the thinking token budget"
        }
        _ => reason,
    };
    let recognized_type = message["api_error_type"]
        .as_str()
        .or_else(|| message["error"]["type"].as_str())
        .filter(|kind| {
            matches!(
                *kind,
                "invalid_request_error"
                    | "authentication_error"
                    | "billing_error"
                    | "permission_error"
                    | "not_found_error"
                    | "request_too_large"
                    | "rate_limit_error"
                    | "api_error"
                    | "timeout_error"
                    | "overloaded_error"
            )
        });
    let upstream_type = recognized_type.unwrap_or("unknown");
    let rejected_field = field.unwrap_or("unknown");
    tracing::debug!(
        http_status = status,
        upstream_type,
        rejected_field,
        "Claude service rejected a request as invalid"
    );
    let http_status = status.map_or_else(|| "unknown".to_owned(), |status| status.to_string());
    let mut error = Error::invalid(format!(
        "{reason} (HTTP status: {http_status}; upstream type: {upstream_type}; rejected field: {rejected_field})"
    ));
    error.status = status.map(|status| status as u16);
    error.code = recognized_type.map(str::to_owned);
    error
}

fn strip_api_error_prefix(raw: &str, status: Option<u64>) -> Option<&str> {
    let status = status.filter(|status| (400..=499).contains(status))?;
    let (code, text) = raw.strip_prefix("API Error: ")?.split_once(' ')?;
    if code.len() != 3 || code.parse::<u64>().ok() != Some(status) {
        return None;
    }
    Some(text)
}

fn unwrap_upstream_message(text: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = text.trim_start();
    if trimmed.starts_with('{')
        && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
        && let Some(inner) = parsed["error"]["message"].as_str()
    {
        return std::borrow::Cow::Owned(inner.to_owned());
    }
    std::borrow::Cow::Borrowed(text)
}

fn rejected_field(message: &Value, status: Option<u64>) -> Option<&'static str> {
    let raw = match message["type"].as_str()? {
        "error"
            if matches!(
                message["error"]["type"].as_str(),
                Some("invalid_request_error" | "request_too_large")
            ) =>
        {
            message["error"]["message"].as_str()?
        }
        "assistant" if message["is_api_error_message"] == true => {
            let part = &message["message"]["content"][0];
            if part["type"] != "text" {
                return None;
            }
            strip_api_error_prefix(part["text"].as_str()?, status)?
        }
        "result" if message["is_error"] == true => {
            strip_api_error_prefix(message["result"].as_str()?, status)?
        }
        _ => return None,
    };
    let text = unwrap_upstream_message(raw);
    if text.to_ascii_lowercase().contains("extra usage") {
        return Some("extra_usage");
    }
    let prefix = match text.split_once(':') {
        Some((field, _)) => field,
        None if text.contains("anthropic-beta") => return Some("anthropic-beta"),
        None => return None,
    };
    match prefix {
        "thinking.budget_tokens" => Some("thinking.budget_tokens"),
        "thinking.enabled.budget_tokens" => Some("thinking.enabled.budget_tokens"),
        "thinking" | "thinking.adaptive" | "thinking.display" | "thinking.type" => Some("thinking"),
        "max_tokens" => Some("max_tokens"),
        "model" => Some("model"),
        "metadata" => Some("metadata"),
        "system" => Some("system"),
        "output_config" | "output_config.effort" => Some("output_config"),
        "anthropic-beta" | "betas" => Some("anthropic-beta"),
        field if field == "messages" || field.starts_with("messages.") => Some("messages"),
        field
            if field.len() <= 192
                && field
                    .strip_prefix("tools.")
                    .and_then(|path| path.split_once(".custom.input_schema"))
                    .is_some_and(|(index, suffix)| {
                        !index.is_empty()
                            && index.bytes().all(|byte| byte.is_ascii_digit())
                            && (suffix.is_empty()
                                || suffix.strip_prefix('.').is_some_and(|suffix| {
                                    suffix.split('.').all(|key| {
                                        !key.is_empty()
                                            && key.bytes().all(|byte| {
                                                byte.is_ascii_alphanumeric()
                                                    || matches!(byte, b'_' | b'-')
                                            })
                                    })
                                }))
                    }) =>
        {
            Some("tools[].custom.input_schema")
        }
        _ => None,
    }
}

impl Message {
    fn new(id: &str, receipt: &Value, streamed: bool) -> Self {
        let mut usage = receipt["usage"].as_object().cloned().unwrap_or_default();
        usage.remove("output_tokens");
        Self {
            id: id.to_owned(),
            blocks: BTreeMap::new(),
            usage,
            thinking_tokens: None,
            stop: receipt["stop_reason"].as_str().map(str::to_owned),
            streamed,
        }
    }

    fn delta(
        &mut self,
        event: &Value,
        tools: &BTreeMap<String, String>,
        output: &mut Vec<Value>,
    ) -> Result<(), Error> {
        let kind = required(event, "type")?;
        if kind == "message_delta" {
            let stop = event["delta"]["stop_reason"].as_str();
            if let Some(usage) = event["usage"].as_object() {
                self.merge_usage(usage, stop.is_some(), true);
            }
            if let Some(reason) = stop {
                self.stop = Some(reason.to_owned());
                let usage = &event["usage"];
                self.thinking_tokens = usage["output_tokens_details"]["thinking_tokens"]
                    .as_u64()
                    .zip(usage["output_tokens"].as_u64())
                    .filter(|(thinking, output)| thinking <= output)
                    .map(|(thinking, _)| thinking);
            }
            return Ok(());
        }
        let index = event["index"].as_u64().ok_or_else(invalid)?;
        if kind == "content_block_start" {
            if self.blocks.contains_key(&index) {
                return Err(invalid());
            }
            let block = Block::start(&self.id, index, &event["content_block"], tools, output)?;
            self.blocks.insert(index, block);
            return Ok(());
        }
        let block = self.blocks.get_mut(&index).ok_or_else(invalid)?;
        if block.closed {
            return Err(invalid());
        }
        match kind {
            "content_block_stop" => {
                block.close(output);
                Ok(())
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                match (block.kind, required(delta, "type")?) {
                    ("text", "text_delta") => block.append(required(delta, "text")?, output),
                    ("text", "citations_delta") => {}
                    ("reasoning", "thinking_delta") => {
                        block.append(required(delta, "thinking")?, output)
                    }
                    ("tool", "input_json_delta") => block
                        .fragments
                        .push(required(delta, "partial_json")?.to_owned()),
                    ("reasoning" | "redacted", "signature_delta") => {}
                    _ => return Err(invalid()),
                }
                Ok(())
            }
            _ => Err(invalid()),
        }
    }

    fn aggregate(
        &mut self,
        receipt: &Value,
        tools: &BTreeMap<String, String>,
        output: &mut Vec<Value>,
    ) -> Result<(), Error> {
        if self.stop.is_none() {
            self.stop = receipt["stop_reason"].as_str().map(str::to_owned);
        }
        if let Some(usage) = receipt["usage"].as_object() {
            self.merge_usage(usage, false, false);
        }
        let content = receipt["content"].as_array().ok_or_else(invalid)?;
        for (index, part) in content.iter().enumerate() {
            let index = if self.streamed {
                if content.len() > 1 {
                    index as u64
                } else {
                    self.blocks
                        .iter()
                        .find(|(_, block)| !block.received && block.agrees(part))
                        .or_else(|| {
                            self.blocks
                                .iter()
                                .find(|(_, block)| block.received && block.agrees(part))
                        })
                        .map(|(index, _)| *index)
                        .ok_or_else(invalid)?
                }
            } else {
                let index = self.blocks.len() as u64;
                let mut block = Block::start(&self.id, index, part, tools, output)?;
                block.close(output);
                self.blocks.insert(index, block);
                index
            };
            let block = self.blocks.get_mut(&index).ok_or_else(invalid)?;
            if !block.agrees(part) || (block.received && block.initial != *part) {
                return Err(invalid());
            }
            let key = match block.kind {
                "text" => "text",
                "reasoning" => "thinking",
                _ => "",
            };
            if !key.is_empty() && part[key] != block.value {
                return Err(invalid());
            }
            block.received = true;
            block.initial = part.clone();
        }
        Ok(())
    }

    fn merge_usage(&mut self, usage: &serde_json::Map<String, Value>, output: bool, latest: bool) {
        for (key, value) in usage {
            if key == "cache_creation" {
                for bucket in CACHE_CREATION_BUCKETS {
                    if let Some(count) = value[bucket].as_u64().filter(|&n| n <= MAX_TOKEN_COUNT)
                        && (latest
                            || self
                                .usage
                                .get(key)
                                .is_none_or(|value| value[bucket].is_null()))
                    {
                        self.usage.entry(key.clone()).or_insert_with(|| json!({}))[bucket] =
                            json!(count);
                    }
                }
            } else if (key != "output_tokens" || output)
                && value.as_u64().is_some_and(|n| n <= MAX_TOKEN_COUNT)
                && (latest || !self.usage.contains_key(key))
            {
                self.usage.insert(key.clone(), value.clone());
            }
        }
    }
}

impl Block {
    fn start(
        message: &str,
        index: u64,
        part: &Value,
        tools: &BTreeMap<String, String>,
        output: &mut Vec<Value>,
    ) -> Result<Self, Error> {
        let (kind, id, text) = match required(part, "type")? {
            "text" => (
                "text",
                format!("{message}:{index}"),
                required(part, "text")?,
            ),
            "thinking" => (
                "reasoning",
                format!("{message}:{index}"),
                required(part, "thinking")?,
            ),
            "redacted_thinking" => ("redacted", format!("{message}:{index}"), ""),
            "tool_use" if tools.contains_key(required(part, "name")?) => {
                ("tool", required(part, "id")?.to_owned(), "")
            }
            _ => return Err(invalid()),
        };
        let mut block = Self {
            kind,
            id,
            value: String::new(),
            initial: part.clone(),
            fragments: Vec::new(),
            received: false,
            closed: false,
        };
        if matches!(kind, "text" | "reasoning") {
            output.push(json!({"kind":format!("{kind}-start"),"id":block.id}));
            block.append(text, output);
        }
        Ok(block)
    }

    fn append(&mut self, text: &str, output: &mut Vec<Value>) {
        if !text.is_empty() {
            self.value.push_str(text);
            output.push(json!({"kind":format!("{}-delta", self.kind),"id":self.id,"delta":text}));
        }
    }

    fn close(&mut self, output: &mut Vec<Value>) {
        if !self.closed && matches!(self.kind, "text" | "reasoning") {
            output.push(json!({"kind":format!("{}-end", self.kind),"id":self.id}));
        }
        self.closed = true;
    }

    fn agrees(&self, part: &Value) -> bool {
        match self.kind {
            "tool" => {
                part["type"] == "tool_use"
                    && part["id"] == self.id
                    && part["name"] == self.initial["name"]
            }
            "text" => part["type"] == "text" && part["text"] == self.value,
            "reasoning" => part["type"] == "thinking" && part["thinking"] == self.value,
            "redacted" => part["type"] == "redacted_thinking",
            _ => false,
        }
    }
}

fn required<'a>(value: &'a Value, name: &str) -> Result<&'a str, Error> {
    value[name].as_str().ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_used_handles_absent_optional_cache_token_fields() {
        let tools = BTreeMap::new();
        let finish_with = |start_usage: Value, delta_usage: Value| {
            let mut stream = Stream::new(true);
            for frame in [
                json!({
                    "type": "stream_event",
                    "event": {
                        "type": "message_start",
                        "message": {
                            "id": "msg_partial_cache",
                            "model": "claude-test",
                            "usage": start_usage,
                        }
                    }
                }),
                json!({
                    "type": "stream_event",
                    "event": {
                        "type": "content_block_start",
                        "index": 0,
                        "content_block": {"type": "text", "text": "ok"}
                    }
                }),
                json!({
                    "type": "stream_event",
                    "event": {"type": "content_block_stop", "index": 0}
                }),
                json!({
                    "type": "stream_event",
                    "event": {
                        "type": "message_delta",
                        "delta": {"stop_reason": "end_turn"},
                        "usage": delta_usage,
                    }
                }),
                json!({"type": "stream_event", "event": {"type": "message_stop"}}),
                json!({
                    "type": "result",
                    "subtype": "success",
                    "is_error": false,
                    "usage": delta_usage,
                }),
            ] {
                stream
                    .raw(&frame, "claude-test", "2.1.334", &tools)
                    .unwrap();
            }
            stream.finish("end_turn").unwrap()
        };

        let missing_cache_creation = finish_with(
            json!({"input_tokens": 500, "cache_read_input_tokens": 10000}),
            json!({"output_tokens": 200}),
        );
        assert_eq!(missing_cache_creation["contextUsed"], json!(10700));

        let missing_cache_read = finish_with(
            json!({"input_tokens": 500, "cache_creation_input_tokens": 300}),
            json!({"output_tokens": 200}),
        );
        assert_eq!(missing_cache_read["contextUsed"], json!(1000));

        let missing_both_cache_fields =
            finish_with(json!({"input_tokens": 500}), json!({"output_tokens": 200}));
        assert_eq!(missing_both_cache_fields["contextUsed"], json!(700));

        let missing_input_tokens = finish_with(json!({}), json!({"output_tokens": 200}));
        assert!(missing_input_tokens["contextUsed"].is_null());
    }

    #[test]
    fn prompt_too_long_sets_context_overflow_flag() {
        let tools = BTreeMap::new();
        for frame in [
            json!({
                "type": "assistant",
                "is_api_error_message": true,
                "api_error": "prompt_too_long",
                "api_error_status": 400
            }),
            json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "terminal_reason": "prompt_too_long"
            }),
        ] {
            let error = Stream::new(true)
                .raw(&frame, "claude-test", "2.1.334", &tools)
                .unwrap_err();
            assert!(error.context_overflow, "{frame}");
            assert_eq!(
                error.message,
                "The Claude service rejected the request's context length"
            );
        }
    }
}
