use super::compaction_policy::{Advisory, Resolved};
use ycoding_ai::{cache::Hint, llm};
use ycoding_schema::{JsonObject, JsonValue, ObjectEncoder, model, stringify_json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Normal,
    Consider,
    Advised,
    Mandatory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub context_window_tokens: i64,
    pub max_output_tokens: i64,
    pub context_safety_margin_tokens: i64,
}

#[derive(Clone, Copy)]
pub struct Usage<'a> {
    pub system: &'a [llm::TextPart],
    pub tools: &'a [llm::ToolDefinition],
    pub messages: &'a [llm::Message],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Breakdown {
    pub system: i64,
    pub tools: i64,
    pub user: i64,
    pub assistant: i64,
    pub reasoning: i64,
    pub tool_calls: i64,
    pub other: i64,
}

pub fn effective_input_window(info: &model::Info) -> i64 {
    match info.limit.input {
        Some(input) if input.get() > 0 => info.limit.context.get().min(input.get()),
        _ => info.limit.context.get(),
    }
}

pub fn capabilities(info: &model::Info, safety_margin_tokens: i64) -> Capabilities {
    Capabilities {
        context_window_tokens: effective_input_window(info),
        max_output_tokens: info.limit.output.get(),
        context_safety_margin_tokens: safety_margin_tokens,
    }
}

pub fn hard_input_cap_tokens(capabilities: &Capabilities) -> i64 {
    if capabilities.context_window_tokens <= 0 {
        return i64::MAX;
    }
    capabilities.context_window_tokens - capabilities.context_safety_margin_tokens
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Request,
    Downstream,
}

impl Window {
    pub fn of(route_id: &str) -> Self {
        if route_id == "antigravity-acp" {
            Self::Downstream
        } else {
            Self::Request
        }
    }
}

pub fn calibrated_input_pressure(
    window: Window,
    estimate: i64,
    provider_input: Option<i64>,
    estimate_before_measured: Option<i64>,
) -> i64 {
    match (window, provider_input, estimate_before_measured) {
        (Window::Request, Some(reported), before) if reported > 0 => {
            let added = before.map_or(0, |before| (estimate - before).max(0));
            estimate.max(reported.saturating_add(added))
        }
        (Window::Downstream, Some(reported), Some(before)) if reported >= 0 => {
            reported.saturating_add((estimate - before).max(0))
        }
        _ => estimate,
    }
}

pub fn provider_token_ratio(
    window: Window,
    provider_input: Option<i64>,
    estimate_before_measured: Option<i64>,
) -> f64 {
    match (window, provider_input, estimate_before_measured) {
        (Window::Request, Some(reported), Some(before)) if reported > 0 && before > 0 => {
            (reported as f64 / before as f64).max(1.0)
        }
        _ => 1.0,
    }
}

pub fn scale_tokens(tokens: i64, ratio: f64) -> i64 {
    let ratio = if ratio.is_finite() {
        ratio.max(1.0)
    } else {
        1.0
    };
    let scaled = (tokens.max(0) as f64) * ratio;
    let rounded = scaled.round();
    if (scaled - rounded).abs() <= 1e-12 * scaled.max(1.0) {
        rounded as i64
    } else {
        scaled.ceil() as i64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Downstream {
    Continued {
        used: i64,
        size: i64,
        added: Option<i64>,
    },
    Fresh {
        bootstrap: i64,
    },
}

pub fn downstream_budget(
    capabilities: Capabilities,
    estimate: i64,
    downstream: Option<Downstream>,
) -> (i64, Capabilities) {
    match downstream {
        Some(Downstream::Fresh { bootstrap }) => (bootstrap, capabilities),
        Some(Downstream::Continued {
            used,
            size,
            added: Some(added),
        }) if used >= 0 && size > 0 && added >= 0 => (
            used.saturating_add(added),
            Capabilities {
                context_window_tokens: capabilities.context_window_tokens.min(size),
                ..capabilities
            },
        ),
        _ => (estimate, capabilities),
    }
}

pub fn estimate(text: &str) -> i64 {
    let units = text.encode_utf16().count() as f64;
    ((units / 4.0) + 0.5).floor() as i64
}

pub fn estimate_json(value: &JsonValue) -> i64 {
    estimate(&stringify_json(&strip_media(value)))
}

pub fn estimated_overhead_tokens(system: &[llm::TextPart], tools: &[llm::ToolDefinition]) -> i64 {
    estimate(&system_text(system)) + estimate(&stringify_json(&tools_value(tools)))
}

pub fn estimated_input_tokens(usage: Usage) -> i64 {
    estimated_overhead_tokens(usage.system, usage.tools)
        + estimate_json(&JsonValue::Array(
            usage.messages.iter().map(message_value).collect(),
        ))
}

pub fn breakdown(usage: Usage) -> Breakdown {
    let mut totals = Breakdown {
        system: estimate(&system_text(usage.system)),
        tools: if usage.tools.is_empty() {
            0
        } else {
            estimate(&stringify_json(&tools_value(usage.tools)))
        },
        ..Breakdown::default()
    };
    for message in usage.messages {
        for part in &message.content {
            let tool = matches!(part, llm::Part::ToolCall(_) | llm::Part::ToolResult(_))
                || message.role == llm::Role::Tool;
            let category = if tool {
                &mut totals.tool_calls
            } else {
                match (part, message.role) {
                    (llm::Part::Reasoning(_), _) => &mut totals.reasoning,
                    (llm::Part::Text(_), llm::Role::User) => &mut totals.user,
                    (llm::Part::Text(_), llm::Role::Assistant) => &mut totals.assistant,
                    (llm::Part::Text(_), llm::Role::System) => &mut totals.system,
                    _ => &mut totals.other,
                }
            };
            *category += estimate_json(&part_value(part));
        }
    }
    totals
}

pub fn level(capabilities: &Capabilities, policy: &Resolved, estimate: i64) -> Level {
    if capabilities.context_window_tokens <= 0 {
        return Level::Normal;
    }
    let cap = hard_input_cap_tokens(capabilities);
    if cap <= 0 || estimate >= cap {
        return Level::Mandatory;
    }
    let Advisory::Thresholds {
        consider_percent,
        strongly_advised_percent,
    } = policy.advisory
    else {
        return Level::Normal;
    };
    let scaled = estimate * 100;
    if scaled >= capabilities.context_window_tokens * strongly_advised_percent {
        Level::Advised
    } else if scaled >= capabilities.context_window_tokens * consider_percent {
        Level::Consider
    } else {
        Level::Normal
    }
}

fn system_text(system: &[llm::TextPart]) -> String {
    system
        .iter()
        .map(|part| part.text.to_utf8().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

fn tools_value(tools: &[llm::ToolDefinition]) -> JsonValue {
    JsonValue::Array(
        tools
            .iter()
            .map(|tool| {
                ObjectEncoder::new()
                    .field("name", &tool.name)
                    .field("description", &tool.description)
                    .field("inputSchema", &tool.input_schema)
                    .optional("outputSchema", &tool.output_schema)
                    .optional("cache", &tool.cache.as_ref().map(hint_value))
                    .optional("metadata", &tool.metadata)
                    .optional("native", &tool.native)
                    .finish()
            })
            .collect(),
    )
}

fn hint_value(hint: &Hint) -> JsonValue {
    ObjectEncoder::new()
        .field(
            "type",
            match hint.kind {
                ycoding_ai::cache::HintType::Ephemeral => "ephemeral",
                ycoding_ai::cache::HintType::Persistent => "persistent",
            },
        )
        .optional("ttlSeconds", &hint.ttl_seconds)
        .finish()
}

pub fn message_value(message: &llm::Message) -> JsonValue {
    ObjectEncoder::new()
        .optional("id", &message.id)
        .field(
            "role",
            match message.role {
                llm::Role::User => "user",
                llm::Role::Assistant => "assistant",
                llm::Role::System => "system",
                llm::Role::Tool => "tool",
            },
        )
        .field(
            "content",
            &JsonValue::Array(message.content.iter().map(part_value).collect()),
        )
        .optional("metadata", &message.metadata)
        .finish()
}

fn part_value(part: &llm::Part) -> JsonValue {
    match part {
        llm::Part::Text(text) => ObjectEncoder::new()
            .field("type", "text")
            .field("text", &text.text)
            .optional("providerMetadata", &text.provider_metadata)
            .finish(),
        llm::Part::Media(media) => ObjectEncoder::new()
            .field("type", "media")
            .field("mediaType", &media.mime)
            .field(
                "data",
                &match &media.data {
                    llm::MediaData::Encoded(data) => data.clone(),
                    llm::MediaData::Bytes(_) => "".into(),
                },
            )
            .optional("filename", &media.filename)
            .finish(),
        llm::Part::Reasoning(reasoning) => {
            let mut metadata = reasoning.provider_metadata.clone();
            if let Some(JsonValue::Object(providers)) = &mut metadata
                && let Some(JsonValue::Object(state)) = providers.get_mut(&"openai".into())
            {
                state.remove(&"reasoningEncryptedContent".into());
                state.remove(&"compactionEncryptedContent".into());
                if let Some(JsonValue::Object(item)) = state.get_mut(&"opaqueCompactionItem".into())
                {
                    item.remove(&"encrypted_content".into());
                }
            }
            ObjectEncoder::new()
                .field("type", "reasoning")
                .field("text", &reasoning.text)
                .optional("providerMetadata", &metadata)
                .finish()
        }
        llm::Part::ToolCall(call) => ObjectEncoder::new()
            .field("type", "tool-call")
            .field("id", &call.id)
            .field("name", &call.name)
            .field("input", &call.input)
            .optional("providerExecuted", &call.provider_executed)
            .optional("providerMetadata", &call.provider_metadata)
            .finish(),
        llm::Part::ToolResult(result) => ObjectEncoder::new()
            .field("type", "tool-result")
            .field("id", &result.id)
            .field("name", &result.name)
            .field("result", &result.result.to_json())
            .optional("providerExecuted", &result.provider_executed)
            .optional("providerMetadata", &result.provider_metadata)
            .finish(),
    }
}

fn data_uri(value: &str) -> bool {
    let lowered = value.to_ascii_lowercase();
    lowered
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
        .is_some_and(|(media, _)| !media.is_empty() && !media.contains(';'))
}

fn long_base64(value: &str) -> bool {
    value.encode_utf16().count() > 1_024
        && value.chars().all(|ch| {
            ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/' | '=') || ch.is_whitespace()
        })
}

pub fn strip_media(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::String(text) => match text.as_str() {
            Some(text) if data_uri(text) => JsonValue::String("".into()),
            _ => value.clone(),
        },
        JsonValue::Array(items) => JsonValue::Array(items.iter().map(strip_media).collect()),
        JsonValue::Object(fields) => {
            let media = matches!(
                fields.get(&"type".into()),
                Some(JsonValue::String(kind)) if kind.as_str() == Some("media")
            ) && fields.get(&"data".into()).is_some();
            let blank_data = media
                || matches!(
                    fields.get(&"data".into()),
                    Some(JsonValue::String(data))
                        if data.as_str().is_some_and(|data| data_uri(data) || long_base64(data))
                );
            let mut result = JsonObject::new();
            for (key, entry) in fields.iter() {
                let blanked = (key.as_str() == Some("data") && blank_data)
                    || matches!(entry, JsonValue::String(text) if text.as_str().is_some_and(data_uri));
                result.insert(
                    key.clone(),
                    if blanked {
                        JsonValue::String("".into())
                    } else {
                        strip_media(entry)
                    },
                );
            }
            JsonValue::Object(result)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_token_ratio_never_drops_below_one_and_defaults_to_one_without_usage() {
        assert_eq!(provider_token_ratio(Window::Request, None, Some(1000)), 1.0);
        assert_eq!(provider_token_ratio(Window::Request, Some(2200), None), 1.0);
        assert_eq!(
            provider_token_ratio(Window::Request, Some(0), Some(1000)),
            1.0
        );
        assert_eq!(
            provider_token_ratio(Window::Request, Some(1000), Some(0)),
            1.0
        );
        assert_eq!(
            provider_token_ratio(Window::Downstream, Some(2200), Some(1000)),
            1.0
        );
        assert_eq!(
            provider_token_ratio(Window::Request, Some(800), Some(1000)),
            1.0
        );
        assert!((provider_token_ratio(Window::Request, Some(2200), Some(1000)) - 2.2).abs() < 1e-9);
    }

    #[test]
    fn scale_tokens_applies_ratio_and_guards_non_finite_values() {
        assert_eq!(scale_tokens(100_000, 2.2), 220_000);
        assert_eq!(scale_tokens(10, 2.2), 22);
        assert_eq!(scale_tokens(1, 2.2), 3);
        assert_eq!(scale_tokens(100_000, 2.200001), 220_001);
        assert_eq!(scale_tokens(100_000, 0.5), 100_000);
        assert_eq!(scale_tokens(100_000, f64::NAN), 100_000);
        assert_eq!(scale_tokens(100_000, f64::INFINITY), 100_000);
        assert_eq!(scale_tokens(-50, 2.2), 0);
    }

    #[test]
    fn estimated_overhead_tokens_matches_system_plus_tools() {
        let system_text = "system instructions ".repeat(20);
        let system = vec![llm::TextPart::from(system_text.as_str())];
        let tools = vec![llm::ToolDefinition {
            name: "read".into(),
            description: "Read a file".into(),
            input_schema: ycoding_schema::parse_json(r#"{"type":"object"}"#).unwrap(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        }];
        let overhead = estimated_overhead_tokens(&system, &tools);
        assert!(overhead > 0);
        let total = estimated_input_tokens(Usage {
            system: &system,
            tools: &tools,
            messages: &[],
        });
        assert_eq!(
            total,
            overhead + estimate_json(&JsonValue::Array(Vec::new()))
        );
    }
}
