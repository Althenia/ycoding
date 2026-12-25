use ycoding_ai::{cache::Hint, llm};
use ycoding_schema::{
    DomainEncode, JsonValue, LosslessString, ObjectEncoder, agent, llm::ToolContent, model,
    session_message, stringify_json,
};

pub const COMPACTION_TRIGGER_PERCENT: i64 = 70;
pub const COMPACTION_TARGET_PERCENT: i64 = 40;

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

pub fn effective_input_window(info: &model::Info, reserved_output_tokens: i64) -> i64 {
    let input = info.limit.input.map_or(0, |input| input.get());
    if info.limit.context.get() <= 0 {
        return input.max(0);
    }
    let shared = (info.limit.context.get() - reserved_output_tokens.max(0)).max(1);
    if input > 0 { shared.min(input) } else { shared }
}

pub fn requested_output_tokens(agent: Option<&agent::Info>) -> Option<f64> {
    match agent?.request.body.0.get(&"max_tokens".into()) {
        Some(JsonValue::Number(tokens)) => Some(*tokens),
        _ => None,
    }
}

pub fn capabilities(
    info: &model::Info,
    safety_margin_tokens: i64,
    reserved_output_tokens: i64,
) -> Capabilities {
    Capabilities {
        context_window_tokens: effective_input_window(info, reserved_output_tokens),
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
    estimate(&stringify_json(value))
}

pub fn estimated_overhead_tokens(system: &[llm::TextPart], tools: &[llm::ToolDefinition]) -> i64 {
    estimate(&system_text(system)) + estimate(&stringify_json(&tools_value(tools)))
}

pub fn estimated_input_tokens(usage: Usage) -> i64 {
    estimated_overhead_tokens(usage.system, usage.tools)
        + estimate_json(&JsonValue::Array(
            usage.messages.iter().map(message_value).collect(),
        ))
        + usage
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .map(media_tokens)
            .sum::<i64>()
}

/// Counts what `estimated_input_tokens` counts for messages, without holding them.
#[derive(Default)]
pub struct Tally {
    messages: usize,
    units: usize,
    media: i64,
}

impl Tally {
    pub fn add(&mut self, message: &llm::Message) {
        self.messages += 1;
        self.units += stringify_json(&message_value(message))
            .encode_utf16()
            .count();
        self.media += message.content.iter().map(media_tokens).sum::<i64>();
    }

    pub fn tokens(&self) -> i64 {
        let units = 2 + self.units + self.messages.saturating_sub(1);
        estimated_overhead_tokens(&[], &[])
            + ((units as f64 / 4.0) + 0.5).floor() as i64
            + self.media
    }
}

pub fn message_tokens(message: &llm::Message) -> i64 {
    estimate_json(&message_value(message)) + message.content.iter().map(media_tokens).sum::<i64>()
}

fn media_tokens(part: &llm::Part) -> i64 {
    match part {
        llm::Part::Media(media) => {
            let mime = media.mime.as_str().unwrap_or_default();
            match &media.data {
                llm::MediaData::Bytes(bytes) => super::media_tokens::of(mime, bytes, bytes.len()),
                llm::MediaData::Encoded(data) => {
                    super::media_tokens::sent(mime, data.as_str().unwrap_or_default())
                }
            }
        }
        llm::Part::ToolResult(result) => match &result.result {
            llm::ToolResultValue::Content(content) => content.iter().map(file_tokens).sum(),
            _ => 0,
        },
        _ => 0,
    }
}

fn file_tokens(content: &ToolContent) -> i64 {
    match content {
        ToolContent::File(file) => super::media_tokens::sent(
            file.mime.as_str().unwrap_or_default(),
            file.uri.as_str().unwrap_or_default(),
        ),
        ToolContent::Text(_) => 0,
    }
}

fn without_inline(content: &ToolContent) -> ToolContent {
    match content {
        ToolContent::File(file)
            if file
                .uri
                .as_str()
                .is_some_and(|uri| super::media_tokens::inline(uri).is_some()) =>
        {
            let mut file = file.clone();
            file.uri = LosslessString::default();
            ToolContent::File(file)
        }
        content => content.clone(),
    }
}

fn result_value(result: &llm::ToolResultValue) -> JsonValue {
    match result {
        llm::ToolResultValue::Content(content) => JsonValue::Array(
            content
                .iter()
                .map(|content| without_inline(content).encode())
                .collect(),
        ),
        result => result.to_json(),
    }
}

pub(super) fn stored(message: &session_message::Info) -> (JsonValue, i64) {
    let assistant = match message {
        session_message::Info::Assistant(assistant) => assistant,
        session_message::Info::User(user) => {
            let pictures = user
                .files
                .iter()
                .flatten()
                .filter_map(|file| {
                    let mime = file
                        .mime
                        .as_str()
                        .filter(|mime| mime.starts_with("image/"))?;
                    let bytes = file.content.bytes.get().max(0) as usize;
                    Some(super::media_tokens::of(mime, &[], bytes))
                })
                .sum();
            return (message.encode(), pictures);
        }
        _ => return (message.encode(), 0),
    };
    let mut assistant = assistant.clone();
    let mut media = 0;
    for part in &mut assistant.content {
        let session_message::AssistantContent::Tool(tool) = part else {
            continue;
        };
        let content = match &mut tool.state {
            session_message::ToolState::Running(state) => &mut state.content,
            session_message::ToolState::Completed(state) => &mut state.content,
            _ => continue,
        };
        media += content.iter().map(file_tokens).sum::<i64>();
        *content = content.iter().map(without_inline).collect();
    }
    (session_message::Info::Assistant(assistant).encode(), media)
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
            *category += estimate_json(&part_value(part)) + media_tokens(part);
        }
    }
    totals
}

pub fn compaction_due(cap: i64, pressure: i64) -> bool {
    cap < i64::MAX
        && i128::from(pressure) * 100 >= i128::from(cap) * i128::from(COMPACTION_TRIGGER_PERCENT)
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
            .field("data", "")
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
            .field("result", &result_value(&result.result))
            .optional("providerExecuted", &result.provider_executed)
            .optional("providerMetadata", &result.provider_metadata)
            .finish(),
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
