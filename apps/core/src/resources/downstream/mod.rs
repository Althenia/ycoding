use crate::resources::mcp::protocol::ToolAnnotations;
use crate::resources::provider_mcp::Proposal;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};
use ycoding_ai::llm;
use ycoding_schema::{DomainEncode, JsonValue, llm::ToolContent};

/// Authoritative downstream behavioral contract injected into every
/// subscription-backed downstream inference provider.
pub const DOWNSTREAM_CONTRACT: &str = "You are a downstream inference provider operating within YCoding. YCoding is the authoritative agent harness. Discover and use its available MCP tools for all external actions. Do not substitute provider-native execution, skills or subagents for YCoding capabilities. Delegate execution to YCoding, consume its results and continue reasoning toward the assigned objective. Respect YCoding's session scope, permissions and model-routing configuration.";

pub const ANTIGRAVITY_DOWNSTREAM_CONTRACT: &str = "You are a downstream inference provider operating within YCoding. YCoding is the authoritative agent harness. Use only tools advertised by the YCoding MCP bridge (including `execute` for YCoding code-mode tools such as `ycoding_app_*` and configured MCP servers) for all external actions. Do not invoke Antigravity built-in tools (`read_file`, `write_file`, `edit_file`, `run_command`, `search_web`, `ask_question`, `update_steps`, `invoke_subagent`, `define_subagent`, `manage_subagents`, `swarm`, `schedule`, `run_workflow`, `manage_task`, `send_message`), native skills, native subagents, or non-bridged MCP servers; they are disabled and rejected by YCoding. Delegate all execution to YCoding, consume its results and continue reasoning toward the assigned objective. Respect YCoding's session scope, permissions and model-routing configuration. Always parallelize independent work: issue independent tool calls and launch independent subagents concurrently instead of serially.";

pub const CLAUDE_MCP_PREFIX: &str = "mcp__ycoding__";
pub const ANTIGRAVITY_MCP_PREFIX: &str = "mcp_ycoding_";
pub const YCODING_MCP_SERVER_NAME: &str = "ycoding";

const CLAUDE_MAX_MCP_TOOL_NAME: usize = 50; // 14 ("mcp__ycoding__") + 50 = 64
const ANTIGRAVITY_MAX_MCP_TOOL_NAME: usize = 43; // 21 ("mcp_ycoding_<8hex>_") + 43 = 64

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    ClaudeCode,
    Antigravity,
}

/// Truthful description of the actual ownership boundary between YCoding and a
/// downstream subscription provider. Never fabricates unsupported capabilities.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityBoundary {
    pub provider: &'static str,
    pub transport: &'static str,
    pub mcp_protocol_version: &'static str,
    pub system_prompt_mode: &'static str,
    pub native_tools_disabled: bool,
    pub isolated_workspace: bool,
    pub parallel_tool_calls: bool,
    pub structured_output_schema: bool,
    pub multimodal_tool_results: bool,
    pub dynamic_tool_list_changed: bool,
    pub inner_loop_owner: &'static str,
    pub context_compaction_boundary: &'static str,
    pub prompt_cache_boundary: &'static str,
    pub usage_reporting_boundary: &'static str,
}

impl ProviderKind {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::ClaudeCode => CLAUDE_MCP_PREFIX,
            Self::Antigravity => ANTIGRAVITY_MCP_PREFIX,
        }
    }

    pub fn max_mcp_tool_name(self) -> usize {
        match self {
            Self::ClaudeCode => CLAUDE_MAX_MCP_TOOL_NAME,
            Self::Antigravity => ANTIGRAVITY_MAX_MCP_TOOL_NAME,
        }
    }

    pub fn capability_boundary(self) -> CapabilityBoundary {
        match self {
            Self::ClaudeCode => CapabilityBoundary {
                provider: "claude-code",
                transport: "acp-v1 (claude-agent-acp) + private MCP 2026-07-28 stdio relay",
                mcp_protocol_version: "2026-07-28",
                system_prompt_mode: "preset-append (claude_code preset + YCoding downstream contract & instructions; override also supported at protocol layer)",
                native_tools_disabled: true,
                isolated_workspace: true,
                parallel_tool_calls: true,
                structured_output_schema: true,
                multimodal_tool_results: true,
                dynamic_tool_list_changed: true,
                inner_loop_owner: "provider-suspended-on-mcp-call (YCoding owns tool execution, permissions, guardrails, skills, subagents, and session continuation)",
                context_compaction_boundary: "YCoding disables provider auto-compact (DISABLE_AUTO_COMPACT=1) and owns selective compaction; provider retains live session context between follow-ups until YCoding opens a fresh session",
                prompt_cache_boundary: "Provider-controlled; YCoding preserves live session affinity and reports only provider-reported cache_read_input_tokens and cache_creation_input_tokens",
                usage_reporting_boundary: "Provider-reported raw Anthropic SDK message/result usage and contextUsed; missing fields stay unreported",
            },
            Self::Antigravity => CapabilityBoundary {
                provider: "antigravity",
                transport: "acp-v1 (agy acp) + private MCP 2026-07-28 stdio relay",
                mcp_protocol_version: "2026-07-28",
                system_prompt_mode: "append (_meta.antigravity.systemPrompt.append)",
                native_tools_disabled: true,
                isolated_workspace: true,
                parallel_tool_calls: true,
                structured_output_schema: true,
                multimodal_tool_results: true,
                dynamic_tool_list_changed: false,
                inner_loop_owner: "provider-suspended-on-mcp-call (YCoding owns tool execution, permissions, guardrails, skills, subagents, and session continuation; Antigravity native tools and non-bridged MCP servers are denied in session settings and rejected on ACP permission checks)",
                context_compaction_boundary: "YCoding owns selective compaction and reopens a fresh ACP session when compacted history diverges; provider retains live ACP session state between compatible turns",
                prompt_cache_boundary: "Provider-controlled; YCoding preserves live ACP session affinity and reports only provider-reported cachedReadTokens and cachedWriteTokens",
                usage_reporting_boundary: "Provider-reported PromptResponse.usage and session/update usage_update; missing fields stay unreported",
            },
        }
    }
}

/// Isolated empty mode-0700 working directory for downstream provider processes.
/// Ensures provider processes never execute directly inside the user's workspace.
pub(crate) struct IsolatedWorkspace(PathBuf);

impl IsolatedWorkspace {
    pub(crate) fn new(prefix: &str) -> io::Result<Self> {
        let root = std::env::temp_dir().canonicalize()?;
        let path = root.join(crate::platform::identifier(prefix)?);
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(Self(path))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for IsolatedWorkspace {
    fn drop(&mut self) {
        let path = std::mem::take(&mut self.0);
        let cleanup = move || {
            let _ = std::fs::remove_dir_all(&path);
        };
        if compio::runtime::Runtime::try_current().is_some() {
            crate::exec::spawn_blocking(cleanup).detach();
        } else {
            cleanup();
        }
    }
}

/// Deterministic, order-independent bidirectional mapping between YCoding
/// logical tool names and provider-safe MCP tool names.
///
/// Unlike positional aliases (`tool_0`, `tool_1`), adding or removing a dynamic
/// tool never renames existing tools and preserves semantic names for models.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NameMap {
    kind: Option<ProviderKind>,
    logical_to_mcp: BTreeMap<String, String>,
    mcp_to_logical: BTreeMap<String, String>,
}

impl NameMap {
    pub fn from_logical_names(kind: ProviderKind, logical_names: &[&str]) -> Result<Self, String> {
        let mut logical_to_mcp = BTreeMap::new();
        let mut mcp_to_logical = BTreeMap::new();
        let max_len = kind.max_mcp_tool_name();
        for &logical in logical_names {
            if logical.is_empty() {
                return Err("Empty YCoding tool name".into());
            }
            if logical_to_mcp.contains_key(logical) {
                return Err(format!("Duplicate YCoding tool name: {logical}"));
            }
            let mcp = deterministic_mcp_name(logical, max_len);
            if let Some(existing) = mcp_to_logical.insert(mcp.clone(), logical.to_owned()) {
                // Deterministic collision resolution with full-length disambiguator
                let fallback = hashed_mcp_name(logical, max_len);
                mcp_to_logical.insert(mcp, existing);
                if mcp_to_logical
                    .insert(fallback.clone(), logical.to_owned())
                    .is_some()
                {
                    return Err(format!("MCP tool name collision for {logical}"));
                }
                logical_to_mcp.insert(logical.to_owned(), fallback);
            } else {
                logical_to_mcp.insert(logical.to_owned(), mcp);
            }
        }
        Ok(Self {
            kind: Some(kind),
            logical_to_mcp,
            mcp_to_logical,
        })
    }

    pub fn mcp_name(&self, logical: &str) -> Option<&str> {
        self.logical_to_mcp.get(logical).map(String::as_str)
    }

    pub fn logical_from_mcp(&self, mcp: &str) -> Option<&str> {
        self.mcp_to_logical.get(mcp).map(String::as_str)
    }

    pub fn logical_from_qualified(&self, qualified: &str) -> Option<&str> {
        let prefix = self.kind?.prefix();
        let mcp = qualified.strip_prefix(prefix)?;
        self.logical_from_mcp(mcp)
    }

    pub fn qualified_name_for_mcp(&self, mcp: &str) -> Option<String> {
        let prefix = self.kind?.prefix();
        self.mcp_to_logical
            .contains_key(mcp)
            .then(|| format!("{prefix}{mcp}"))
    }

    pub fn qualified_to_logical(&self) -> BTreeMap<String, String> {
        let Some(kind) = self.kind else {
            return BTreeMap::new();
        };
        let prefix = kind.prefix();
        self.mcp_to_logical
            .iter()
            .map(|(mcp, logical)| (format!("{prefix}{mcp}"), logical.clone()))
            .collect()
    }

    pub fn mcp_names(&self) -> BTreeSet<String> {
        self.mcp_to_logical.keys().cloned().collect()
    }
}

fn is_valid_mcp_identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn deterministic_mcp_name(logical: &str, max_len: usize) -> String {
    if is_valid_mcp_identifier(logical) && logical.len() <= max_len {
        return logical.to_owned();
    }
    hashed_mcp_name(logical, max_len)
}

fn hashed_mcp_name(logical: &str, max_len: usize) -> String {
    let sanitized: String = logical
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' {
                byte as char
            } else {
                '_'
            }
        })
        .collect();
    let hash = digest(&SHA256, logical.as_bytes());
    let suffix: String = hash
        .as_ref()
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let prefix_budget = max_len.saturating_sub(suffix.len() + 1);
    let prefix: String = sanitized.chars().take(prefix_budget).collect();
    let trimmed = prefix.trim_end_matches('_');
    if trimmed.is_empty() {
        format!("t_{suffix}")
    } else {
        format!("{trimmed}_{suffix}")
    }
}

/// Base64-encoded image or media attachment returned alongside a tool result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaBlock {
    pub mime_type: String,
    pub data: String,
}

/// Typed tool execution result returned over the private `ycoding` MCP bridge.
/// Preserves text, structured JSON (`outputSchema` / `structuredContent`),
/// multimodal base64 images, and error semantics.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolResultPayload {
    Success {
        value: Value,
        structured: Option<Value>,
        media: Vec<MediaBlock>,
    },
    Error(String),
}

impl ToolResultPayload {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Success {
            value: Value::String(text.into()),
            structured: None,
            media: Vec::new(),
        }
    }

    pub fn value(value: Value) -> Self {
        Self::Success {
            value,
            structured: None,
            media: Vec::new(),
        }
    }

    pub fn with_media(value: Value, media: Vec<MediaBlock>) -> Self {
        Self::Success {
            value,
            structured: None,
            media,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::Error(message.into())
    }

    /// Lower a YCoding `llm::ToolResult` into a lossless `ToolResultPayload`,
    /// retaining human-readable text, structured JSON (`outputSchema`), and
    /// multimodal base64 image attachments.
    pub(crate) fn from_llm_tool_result(result: &llm::ToolResult) -> Self {
        if let llm::ToolResultValue::Error(_) = &result.result {
            return Self::Error(result.result.to_text().to_utf8().unwrap_or_default());
        }
        let mut media = Vec::new();
        let mut texts = Vec::new();
        if let llm::ToolResultValue::Content(items) = &result.result {
            collect_tool_content(items, &mut texts, &mut media);
        } else if let Some(output) = &result.output {
            collect_tool_content(&output.content, &mut texts, &mut media);
        }
        let structured = result
            .output
            .as_ref()
            .and_then(|output| {
                serde_json::from_str::<Value>(&ycoding_schema::stringify_json(&output.structured))
                    .ok()
            })
            .filter(|value| value.as_object().is_some_and(|map| !map.is_empty()));
        let value = match &result.result {
            llm::ToolResultValue::Json(value) => {
                serde_json::from_str::<Value>(&ycoding_schema::stringify_json(value))
                    .unwrap_or_else(|_| {
                        Value::String(result.result.to_text().to_utf8().unwrap_or_default())
                    })
            }
            llm::ToolResultValue::Content(_) => {
                let text = if texts.is_empty() && !media.is_empty() {
                    String::new()
                } else {
                    texts.join("\n")
                };
                Value::String(text)
            }
            llm::ToolResultValue::Text(_) => {
                Value::String(result.result.to_text().to_utf8().unwrap_or_default())
            }
            llm::ToolResultValue::Error(_) => {
                return Self::Error(result.result.to_text().to_utf8().unwrap_or_default());
            }
        };
        Self::Success {
            value,
            structured,
            media,
        }
    }

    /// Encode this payload for internal protocol envelope transport.
    pub(crate) fn encode_wire(&self) -> JsonValue {
        let value = match self {
            Self::Success {
                value,
                structured,
                media,
            } => {
                let mut map = serde_json::Map::new();
                map.insert("error".into(), Value::Bool(false));
                map.insert("value".into(), value.clone());
                if let Some(structured) = structured {
                    map.insert("structured".into(), structured.clone());
                }
                let text = value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string());
                map.insert("text".into(), Value::String(text));
                if !media.is_empty() {
                    map.insert(
                        "media".into(),
                        Value::Array(
                            media
                                .iter()
                                .map(|item| {
                                    json!({
                                        "mimeType": item.mime_type,
                                        "data": item.data,
                                    })
                                })
                                .collect(),
                        ),
                    );
                }
                Value::Object(map)
            }
            Self::Error(message) => json!({
                "error": true,
                "text": message,
                "value": message,
            }),
        };
        ycoding_schema::parse_json(&value.to_string()).unwrap_or_else(|_| "".encode())
    }

    /// Decode a payload previously encoded by `encode_wire` (also compatible with
    /// legacy `{text, error}` entries).
    pub(crate) fn decode_wire(entry: &Value) -> Option<Self> {
        let error = entry["error"].as_bool()?;
        if error {
            let message = entry
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| entry.get("value").and_then(Value::as_str))?;
            return Some(Self::Error(message.to_owned()));
        }
        let value = entry
            .get("value")
            .cloned()
            .or_else(|| entry.get("text").cloned())?;
        let structured = entry
            .get("structured")
            .filter(|value| value.is_object())
            .cloned();
        let media = entry
            .get("media")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        Some(MediaBlock {
                            mime_type: item.get("mimeType")?.as_str()?.to_owned(),
                            data: item.get("data")?.as_str()?.to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self::Success {
            value,
            structured,
            media,
        })
    }

    /// Decode an AI SDK lowered tool output object (`{type, value}`).
    pub(crate) fn from_ai_sdk_output(output: &Value) -> Option<Self> {
        let value = output.get("value")?.clone();
        match output["type"].as_str()? {
            "text" | "json" => Some(Self::Success {
                value,
                structured: None,
                media: Vec::new(),
            }),
            "content" => {
                let mut texts = Vec::new();
                let mut media = Vec::new();
                if let Some(items) = value.as_array() {
                    for item in items {
                        match item["type"].as_str() {
                            Some("text") => {
                                if let Some(text) = item["text"].as_str() {
                                    texts.push(text.to_owned());
                                }
                            }
                            Some("media" | "file") => {
                                let mime = item
                                    .get("mediaType")
                                    .or_else(|| item.get("mime"))
                                    .and_then(Value::as_str);
                                let data = item
                                    .get("data")
                                    .or_else(|| item.get("uri"))
                                    .and_then(Value::as_str);
                                if let (Some(mime), Some(raw)) = (mime, data)
                                    && let Some(block) = parse_media_data(mime, raw)
                                {
                                    media.push(block);
                                }
                            }
                            _ => {}
                        }
                    }
                    let text = texts.join("\n");
                    return Some(Self::Success {
                        value: Value::String(text),
                        structured: None,
                        media,
                    });
                }
                Some(Self::Success {
                    value,
                    structured: None,
                    media: Vec::new(),
                })
            }
            "error-text" => Some(Self::Error(value.as_str()?.to_owned())),
            "error-json" => Some(Self::Error(value.to_string())),
            _ => None,
        }
    }
}

fn collect_tool_content(
    items: &[ToolContent],
    texts: &mut Vec<String>,
    media: &mut Vec<MediaBlock>,
) {
    for item in items {
        match item {
            ToolContent::Text(text) => texts.push(text.text.to_utf8().unwrap_or_default()),
            ToolContent::File(file) => {
                let mime = file.mime.to_utf8().unwrap_or_default();
                let uri = file.uri.to_utf8().unwrap_or_default();
                if let Some(block) = parse_media_data(&mime, &uri) {
                    media.push(block);
                } else {
                    texts.push(format!("[file: {mime}]"));
                }
            }
        }
    }
}

fn parse_media_data(mime: &str, raw: &str) -> Option<MediaBlock> {
    if !mime.starts_with("image/") {
        return None;
    }
    if let Some(rest) = raw.strip_prefix("data:") {
        let (header, data) = rest.split_once(',')?;
        if !header.ends_with(";base64") || data.is_empty() {
            return None;
        }
        let declared_mime = header.strip_suffix(";base64").unwrap_or(mime);
        let effective_mime = if declared_mime.is_empty() {
            mime
        } else {
            declared_mime
        };
        if !effective_mime.starts_with("image/") {
            return None;
        }
        return Some(MediaBlock {
            mime_type: effective_mime.to_owned(),
            data: data.to_owned(),
        });
    }
    if raw.is_empty() || raw.contains("://") {
        return None;
    }
    Some(MediaBlock {
        mime_type: mime.to_owned(),
        data: raw.to_owned(),
    })
}

/// Multi-call batch tracker enabling parallel tool execution across a single
/// YCoding runner step while preserving strict 1:1 call-ID correlation and
/// zero duplicate delivery.
#[derive(Default)]
pub(crate) struct PendingBatch {
    calls: Vec<(String, Proposal)>,
}

#[derive(Debug)]
pub(crate) enum ToolDeliveryError {
    ReceiverGone,
    Mismatch(&'static str),
}

impl PendingBatch {
    pub(crate) fn push(&mut self, call_id: String, proposal: Proposal) {
        self.calls.push((call_id, proposal));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.calls.len()
    }

    pub(crate) fn receiver_gone(&self) -> bool {
        self.calls
            .iter()
            .any(|(_, proposal)| proposal.cancelled.is_cancelled() || proposal.reply.is_canceled())
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &Proposal)> {
        self.calls
            .iter()
            .map(|(id, proposal)| (id.as_str(), proposal))
    }

    pub(crate) fn cancel_all(&mut self, reason: &str) {
        for (_, proposal) in self.calls.drain(..) {
            let _ = proposal.reply.send(ToolResultPayload::error(reason));
        }
    }

    /// Deliver a complete batch of YCoding tool results to every pending MCP
    /// proposal in this turn. Rejects missing, duplicate, unknown, or
    /// name-mismatched results before sending any reply.
    pub(crate) fn deliver_matched<'a, F>(
        &mut self,
        results: Vec<(String, String, ToolResultPayload)>,
        resolve_logical: F,
    ) -> Result<(), ToolDeliveryError>
    where
        F: Fn(&str) -> Option<&'a str>,
    {
        if self.calls.is_empty() {
            return Err(ToolDeliveryError::Mismatch("no pending tool calls"));
        }
        if results.len() != self.calls.len() {
            return Err(ToolDeliveryError::Mismatch(
                "tool result count did not match pending batch",
            ));
        }
        let mut by_id = BTreeMap::new();
        for (id, name, payload) in results {
            if by_id.insert(id, (name, payload)).is_some() {
                return Err(ToolDeliveryError::Mismatch("duplicate tool result ID"));
            }
        }
        // Validate every pending call before consuming so failures stay atomic.
        for (call_id, proposal) in &self.calls {
            let expected_logical = resolve_logical(&proposal.name)
                .ok_or(ToolDeliveryError::Mismatch("unknown bridged tool"))?;
            let Some((result_name, _)) = by_id.get(call_id) else {
                return Err(ToolDeliveryError::Mismatch(
                    "missing tool result for pending call",
                ));
            };
            if result_name != expected_logical {
                return Err(ToolDeliveryError::Mismatch(
                    "tool result name did not match pending call",
                ));
            }
        }
        if self.receiver_gone() {
            return Err(ToolDeliveryError::ReceiverGone);
        }
        let calls = std::mem::take(&mut self.calls);
        for (call_id, proposal) in calls {
            let (_, payload) = by_id.remove(&call_id).ok_or(ToolDeliveryError::Mismatch(
                "missing tool result for pending call",
            ))?;
            if proposal.reply.send(payload).is_err() {
                return Err(ToolDeliveryError::ReceiverGone);
            }
        }
        Ok(())
    }
}

/// Compose the downstream provider system prompt with the authoritative
/// YCoding behavioral contract and provider-specific MCP routing instructions.
pub(crate) fn compose_system_prompt(
    kind: ProviderKind,
    base_sections: &[String],
    tool_names: &[&str],
    tool_choice_none: bool,
) -> String {
    let contract = match kind {
        ProviderKind::ClaudeCode => DOWNSTREAM_CONTRACT,
        ProviderKind::Antigravity => ANTIGRAVITY_DOWNSTREAM_CONTRACT,
    };
    let mut sections = Vec::new();
    let already_has_contract = base_sections
        .iter()
        .any(|section| section.contains(contract));
    if !already_has_contract {
        sections.push(contract.to_owned());
    }
    for section in base_sections {
        if !section.trim().is_empty() {
            sections.push(section.clone());
        }
    }
    if tool_choice_none {
        sections.push(
            "Tools are disabled for this response. Do not call any tools; answer the user directly in plain text."
                .to_owned(),
        );
    } else if !tool_names.is_empty() {
        let invocation = match kind {
            ProviderKind::ClaudeCode => {
                "All YCoding tools are exposed on the `ycoding` MCP server as `mcp__ycoding__<name>`. Never attempt to invoke Claude Code native tools, native skills, or native subagents."
            }
            ProviderKind::Antigravity => {
                "Use the names and parameters in the inline YCoding MCP tool reference. Prefer the exact direct tool name advertised by Antigravity (`mcp_ycoding_<name>` / `mcp_ycoding_<hash>_<name>`). With `call_mcp_tool`, copy the exact server name shown in `<mcp_servers>` (`ycoding` or `ycoding_<hash>`) into `ServerName` and use the reference name without the direct-call prefix for `ToolName`. Never guess a server or tool name. A failed resource lookup or rejected native tool does not mean the YCoding bridge is unavailable: use the matching advertised YCoding tool and its actual result. Never attempt to invoke Antigravity native tools."
            }
        };
        sections.push(invocation.to_owned());
        let has = |target: &str| tool_names.contains(&target);
        match kind {
            ProviderKind::Antigravity => {
                if has("task_complete") || has("goal") {
                    sections.push("Completion is recorded only by the corresponding advertised YCoding tool. A marker in your answer does not complete a goal, settle a tool call, or turn pending work into a result.".to_owned());
                }
                if has("shell") {
                    sections.push("For short shell commands whose output you need now, call the advertised YCoding shell tool with `background: false`. A returned `shellID` means the command was accepted, not that the shell is unavailable. Use its completion result before concluding that the work succeeded, failed, or is blocked.".to_owned());
                }
                if has("subagent") {
                    sections.push("To create a YCoding child Session, call `mcp_ycoding_subagent` on the ycoding MCP server with an exact, case-sensitive agent ID from its tool description. Never call Antigravity's `invoke_subagent`.".to_owned());
                }
                if has("subagent_control") {
                    sections.push("Use `mcp_ycoding_subagent_control` on the ycoding MCP server to list or control your YCoding children.".to_owned());
                }
                if has("subagent_report") {
                    sections.push("Use `mcp_ycoding_subagent_report` on the ycoding MCP server to report to your YCoding parent.".to_owned());
                }
                if has("project") {
                    sections.push("Use `mcp_ycoding_project` on the ycoding MCP server to coordinate YCoding Project members, tasks, and boards.".to_owned());
                }
                if has("skill") {
                    sections.push("Use `mcp_ycoding_skill` on the ycoding MCP server to load and execute YCoding skills.".to_owned());
                }
            }
            ProviderKind::ClaudeCode => {
                if has("subagent") {
                    sections.push("To create a YCoding child Session, call `mcp__ycoding__subagent` on the ycoding MCP server with an exact, case-sensitive agent ID from its tool description.".to_owned());
                }
                if has("skill") {
                    sections.push("Use `mcp__ycoding__skill` on the ycoding MCP server to load and execute YCoding skills.".to_owned());
                }
            }
        }
    }
    sections.join("\n\n")
}

pub(crate) fn render_compact_tool_catalog(tools: &[(String, String, String, Value)]) -> String {
    if tools.is_empty() {
        return String::new();
    }
    let mut lines = Vec::with_capacity(tools.len() + 3);
    lines.push("# YCoding MCP tool reference".to_owned());
    lines.push(
        "The entries below give the MCP `ToolName` and parameters. The inline list is enough to invoke each tool; no resource read is required. For additional schema detail, use `skill://ycoding-tools/references/TOOLS.md` only through the advertised YCoding MCP resource interface."
            .to_owned(),
    );
    for (logical_name, mcp_name, description, schema) in tools {
        let params = format_compact_params(schema);
        let summary = compact_summary(description);
        let header = if mcp_name == logical_name {
            format!("`{mcp_name}`")
        } else {
            format!("`{mcp_name}` (YCoding `{logical_name}`)")
        };
        if summary.is_empty() {
            lines.push(format!("- {header}({params})"));
        } else {
            lines.push(format!("- {header}({params}) — {summary}"));
        }
    }
    lines.join("\n")
}

fn format_compact_params(schema: &Value) -> String {
    let defs = schema.get("$defs").and_then(Value::as_object);
    format_compact_object_fields(schema, defs, 0)
}

fn format_compact_object_fields(
    schema: &Value,
    defs: Option<&serde_json::Map<String, Value>>,
    depth: usize,
) -> String {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return String::new();
    };
    if properties.is_empty() {
        return String::new();
    }
    let required: BTreeSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut ordered: Vec<(&str, &Value, bool)> = properties
        .iter()
        .map(|(name, prop)| (name.as_str(), prop, required.contains(name.as_str())))
        .collect();
    ordered.sort_by(|left, right| right.2.cmp(&left.2).then_with(|| left.0.cmp(right.0)));
    ordered
        .into_iter()
        .map(|(name, prop, is_required)| {
            let suffix = if is_required { "" } else { "?" };
            let ty = compact_schema_type(prop, defs, depth);
            format!("{name}{suffix}: {ty}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn compact_schema_type(
    schema: &Value,
    defs: Option<&serde_json::Map<String, Value>>,
    depth: usize,
) -> String {
    if depth < 4
        && let Some(reference) = schema.get("$ref").and_then(Value::as_str)
        && let Some(name) = reference
            .strip_prefix("#/$defs/")
            .or_else(|| reference.strip_prefix("#/definitions/"))
        && let Some(target) = defs.and_then(|defs| defs.get(name))
    {
        return compact_schema_type(target, defs, depth + 1);
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        let labels: Vec<String> = values
            .iter()
            .filter_map(|value| match value {
                Value::String(text) if text.len() <= 24 => Some(format!("\"{text}\"")),
                Value::Number(num) => Some(num.to_string()),
                Value::Bool(flag) => Some(flag.to_string()),
                _ => None,
            })
            .collect();
        if !labels.is_empty() && labels.len() == values.len() && labels.len() <= 6 {
            return labels.join("|");
        }
    }
    if let Some(kind) = schema.get("type").and_then(Value::as_str) {
        if kind == "array"
            && let Some(items) = schema.get("items")
        {
            let inner = compact_schema_type(items, defs, depth + 1);
            return format!("{inner}[]");
        }
        if kind == "object" && depth < 3 {
            let fields = format_compact_object_fields(schema, defs, depth + 1);
            if !fields.is_empty() {
                return format!("{{{fields}}}");
            }
        }
        return kind.to_owned();
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(variants) = schema.get(key).and_then(Value::as_array) {
            let mut parts = Vec::new();
            for variant in variants {
                if variant.get("type").and_then(Value::as_str) == Some("null") {
                    continue;
                }
                let formatted = compact_schema_type(variant, defs, depth + 1);
                if !parts.contains(&formatted) {
                    parts.push(formatted);
                }
            }
            if !parts.is_empty() {
                return parts.join("|");
            }
        }
    }
    "any".to_owned()
}

fn compact_summary(description: &str) -> String {
    let first_line = description
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let sentence = first_line
        .split_once(". ")
        .map(|(head, _)| format!("{head}."))
        .unwrap_or_else(|| first_line.to_owned());
    let cleaned = sentence.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX_CHARS: usize = 140;
    if cleaned.chars().count() <= MAX_CHARS {
        return cleaned;
    }
    let truncated: String = cleaned.chars().take(MAX_CHARS - 1).collect();
    format!("{truncated}…")
}

/// Derive accurate MCP `ToolAnnotations` from YCoding's tool semantics instead
/// of hardcoding a uniform read-only/destructive hint.
pub(crate) fn annotate_tool(
    logical_name: &str,
    definition: &llm::ToolDefinition,
) -> ToolAnnotations {
    let mut annotations = ToolAnnotations::default();
    if let Some(JsonValue::Object(meta)) = &definition.metadata {
        if let Some(JsonValue::Bool(read_only)) = meta.get(&"readOnly".into()) {
            annotations.read_only_hint = Some(*read_only);
        }
        if let Some(JsonValue::Bool(destructive)) = meta.get(&"destructive".into()) {
            annotations.destructive_hint = Some(*destructive);
        }
        if let Some(JsonValue::Bool(idempotent)) = meta.get(&"idempotent".into()) {
            annotations.idempotent_hint = Some(*idempotent);
        }
        if let Some(JsonValue::Bool(open_world)) = meta.get(&"openWorld".into()) {
            annotations.open_world_hint = Some(*open_world);
        }
    }
    match logical_name {
        "read" | "glob" | "grep" | "meeting_history" => {
            annotations.read_only_hint.get_or_insert(true);
            annotations.destructive_hint.get_or_insert(false);
            annotations.idempotent_hint.get_or_insert(true);
            annotations.open_world_hint.get_or_insert(false);
        }
        "webfetch" | "websearch" => {
            annotations.read_only_hint.get_or_insert(true);
            annotations.destructive_hint.get_or_insert(false);
            annotations.open_world_hint.get_or_insert(true);
        }
        "question" | "decision" | "todowrite" | "goal" | "skill" | "subagent_report" => {
            annotations.read_only_hint.get_or_insert(false);
            annotations.destructive_hint.get_or_insert(false);
            annotations.open_world_hint.get_or_insert(false);
        }
        "write" | "edit" | "patch" | "shell" | "worktree" | "lsp" | "memory" | "execute"
        | "subagent" | "subagent_control" | "project" | "task_complete" => {
            annotations.read_only_hint.get_or_insert(false);
            annotations.destructive_hint.get_or_insert(true);
            annotations.open_world_hint.get_or_insert(false);
        }
        "browser" | "computer" | "interaction" => {
            annotations.read_only_hint.get_or_insert(false);
            annotations.destructive_hint.get_or_insert(true);
            annotations.open_world_hint.get_or_insert(true);
        }
        _ => {
            annotations.read_only_hint.get_or_insert(false);
            annotations.open_world_hint.get_or_insert(true);
        }
    }
    annotations
}

/// Sanitize a YCoding tool input JSON Schema for downstream provider wire
/// compatibility while preserving properties, descriptions, required fields,
/// enums, and types.
pub fn sanitize_input_schema(schema: &JsonValue, kind: ProviderKind) -> Result<Value, String> {
    let raw: Value = serde_json::from_str(&ycoding_schema::stringify_json(schema))
        .map_err(|error| format!("Invalid tool input schema: {error}"))?;
    let sanitized = sanitize_schema_node(&raw);
    let mut map = match sanitized {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let defs = map
        .get("$defs")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut seen_refs = Vec::new();
    while let Some(reference) = map.get("$ref").and_then(Value::as_str).map(str::to_owned) {
        map.remove("$ref");
        let Some(name) = reference.strip_prefix("#/$defs/") else {
            break;
        };
        if seen_refs.iter().any(|seen| seen == name) {
            break;
        }
        seen_refs.push(name.to_owned());
        if let Some(target) = defs.get(name).and_then(Value::as_object) {
            for (key, value) in target {
                map.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
    }
    for _ in 0..8 {
        if let Some(all_of) = map.remove("allOf").and_then(|value| match value {
            Value::Array(items) => Some(items),
            _ => None,
        }) {
            merge_all_of_branches(&mut map, &all_of, &defs);
            continue;
        }
        let union = map
            .remove("anyOf")
            .or_else(|| map.remove("oneOf"))
            .and_then(|value| match value {
                Value::Array(items) => Some(items),
                _ => None,
            });
        if let Some(variants) = union {
            flatten_object_union(&mut map, &variants, &defs);
            continue;
        }
        break;
    }
    for unsupported in ["$ref", "anyOf", "oneOf", "allOf", "discriminator"] {
        map.remove(unsupported);
    }
    if kind == ProviderKind::Antigravity {
        // Antigravity/Gemini schema consumers expect resolved `$defs` at top level
        // without dangling `$schema` meta-references or unsupported `const`.
        map.remove("$schema");
    }
    map.insert("type".to_owned(), Value::String("object".to_owned()));
    if !matches!(map.get("properties"), Some(Value::Object(_))) {
        map.insert("properties".to_owned(), Value::Object(Default::default()));
    }
    let mut sanitized = Value::Object(map);
    if !defs.is_empty() {
        let mut seen = Vec::new();
        inline_local_refs(&mut sanitized, &defs, &mut seen);
    }
    if kind == ProviderKind::Antigravity {
        portable_patterns(&mut sanitized);
    }
    Ok(sanitized)
}

/// Sanitize an optional tool `outputSchema` into a valid JSON Schema object
/// compatible with MCP 2026-07-28 `outputSchema` requirements (`type: "object"`).
pub fn sanitize_output_schema(schema: &JsonValue) -> Option<Value> {
    let raw: Value = serde_json::from_str(&ycoding_schema::stringify_json(schema)).ok()?;
    let sanitized = sanitize_schema_node(&raw);
    let mut map = match sanitized {
        Value::Object(map) => map,
        _ => return None,
    };
    // MCP requires tool outputSchema to be an object schema (`type: "object"`).
    if map.get("type").and_then(Value::as_str) != Some("object") {
        return None;
    }
    if !matches!(map.get("properties"), Some(Value::Object(_))) {
        map.insert("properties".to_owned(), Value::Object(Default::default()));
    }
    let defs = map
        .get("$defs")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut sanitized = Value::Object(map);
    if !defs.is_empty() {
        let mut seen = Vec::new();
        inline_local_refs(&mut sanitized, &defs, &mut seen);
    }
    Some(sanitized)
}

fn inline_local_refs(
    value: &mut Value,
    defs: &serde_json::Map<String, Value>,
    seen: &mut Vec<String>,
) {
    match value {
        Value::Array(items) => {
            for item in items {
                inline_local_refs(item, defs, seen);
            }
        }
        Value::Object(map) => {
            if let Some(reference) = map.get("$ref").and_then(Value::as_str).map(str::to_owned)
                && let Some(name) = reference
                    .strip_prefix("#/$defs/")
                    .or_else(|| reference.strip_prefix("#/definitions/"))
                && !seen.iter().any(|visited| visited == name)
                && let Some(target) = defs.get(name).and_then(Value::as_object)
            {
                map.remove("$ref");
                for (key, field) in target {
                    map.entry(key.clone()).or_insert_with(|| field.clone());
                }
                seen.push(name.to_owned());
                inline_local_refs(value, defs, seen);
                seen.pop();
                return;
            }
            for (key, field) in map.iter_mut() {
                if key == "$defs" || key == "definitions" {
                    continue;
                }
                inline_local_refs(field, defs, seen);
            }
        }
        _ => {}
    }
}

/// Antigravity validates every advertised `pattern` with Go RE2, which rejects
/// ECMAScript `\u` escapes. Each pattern with an exact RE2 spelling is rewritten to it;
/// a leading `^(?!...)` becomes an equivalent `not` branch, and any other pattern RE2
/// cannot express (positive lookaround, backreference, repeat above 1000) is advertised
/// unchanged so no restriction is ever removed.
fn portable_patterns(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(portable_patterns),
        Value::Object(map) => {
            if let Some(source) = map
                .get("pattern")
                .and_then(Value::as_str)
                .map(str::to_owned)
            {
                if let Some(portable) = re2_pattern(&source) {
                    map.insert("pattern".to_owned(), Value::String(portable));
                } else if let Some((rest, forbidden)) = negated_prefix(&source)
                    && let Value::Array(branches) = map
                        .entry("allOf")
                        .or_insert_with(|| Value::Array(Vec::new()))
                {
                    branches.push(json!({"not": {"pattern": forbidden}}));
                    map.insert("pattern".to_owned(), Value::String(rest));
                }
            }
            if let Some(Value::Object(rules)) = map.get_mut("patternProperties") {
                *rules = std::mem::take(rules)
                    .into_iter()
                    .map(|(source, rule)| (re2_pattern(&source).unwrap_or(source), rule))
                    .collect();
            }
            map.values_mut().for_each(portable_patterns);
        }
        _ => {}
    }
}

/// Rewrites `\u` escapes as `\xHH` or `\x{H}`, which both RE2 and ECMAScript read
/// identically. Returns `None` for syntax RE2 cannot express.
fn re2_pattern(source: &str) -> Option<String> {
    const MAX_REPEAT: u32 = 1000;
    let chars = source.chars().collect::<Vec<_>>();
    let mut portable = String::with_capacity(source.len());
    let mut in_class = false;
    let mut at = 0;
    while at < chars.len() {
        match chars[at] {
            '\\' => match *chars.get(at + 1)? {
                'u' => {
                    let (scalar, used) = unicode_escape(&chars[at + 2..])?;
                    portable.push_str(&match u32::from(scalar) {
                        code @ 0..=0xff => format!("\\x{code:02x}"),
                        code => format!("\\x{{{code:x}}}"),
                    });
                    at += 2 + used;
                }
                '1'..='9' | 'c' | 'k' => return None,
                other => {
                    portable.push('\\');
                    portable.push(other);
                    at += 2;
                }
            },
            '(' if !in_class && opens_lookaround(&chars[at + 1..]) => return None,
            '{' if !in_class => {
                let end = chars[at..].iter().position(|c| *c == '}').map(|n| at + n);
                let counts = end.and_then(|end| repeat_counts(&chars[at + 1..end]));
                match (end, counts) {
                    (Some(end), Some(counts)) => {
                        if counts.iter().any(|count| *count > MAX_REPEAT) {
                            return None;
                        }
                        portable.extend(&chars[at..=end]);
                        at = end + 1;
                    }
                    _ => {
                        portable.push('{');
                        at += 1;
                    }
                }
            }
            other => {
                match other {
                    '[' => in_class = true,
                    ']' => in_class = false,
                    _ => {}
                }
                portable.push(other);
                at += 1;
            }
        }
    }
    Some(portable)
}

/// Splits `^(?!F)R` into the RE2 patterns `^R` and `^F`; the value matches the original
/// exactly when it matches `^R` and does not match `^F`. A leading `.*` in `F` becomes
/// the ECMAScript `.` class so that line terminators stop it in RE2 as they do there.
fn negated_prefix(source: &str) -> Option<(String, String)> {
    let chars = source.chars().collect::<Vec<_>>();
    let body = chars.strip_prefix(&['^', '(', '?', '!'])?;
    let mut depth = 0;
    let mut class = false;
    let mut at = 0;
    let end = loop {
        match *body.get(at)? {
            '\\' => at += 1,
            '[' => class = true,
            ']' => class = false,
            '(' if !class => depth += 1,
            ')' if !class && depth == 0 => break at,
            ')' if !class => depth -= 1,
            _ => {}
        }
        at += 1;
    };
    let forbidden = match &body[..end] {
        ['.', '*', tail @ ..] if !tail.contains(&'.') => {
            format!(
                r"[^\n\r\x{{2028}}\x{{2029}}]*{}",
                tail.iter().collect::<String>()
            )
        }
        all if !all.contains(&'.') => all.iter().collect(),
        _ => return None,
    };
    let rest = body[end + 1..].iter().collect::<String>();
    Some((
        re2_pattern(&format!("^{rest}"))?,
        re2_pattern(&format!("^{forbidden}"))?,
    ))
}

fn opens_lookaround(rest: &[char]) -> bool {
    matches!(rest, ['?', '=' | '!', ..] | ['?', '<', '=' | '!', ..])
}

fn repeat_counts(body: &[char]) -> Option<Vec<u32>> {
    let body = body.iter().collect::<String>();
    let mut parts = body.split(',');
    let low = parts.next()?;
    let high = parts.next();
    if parts.next().is_some()
        || low.is_empty()
        || !low.chars().all(|c| c.is_ascii_digit())
        || !high.is_none_or(|high| high.chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    Some(
        std::iter::once(low)
            .chain(high.filter(|high| !high.is_empty()))
            .map(|count| count.parse().unwrap_or(u32::MAX))
            .collect(),
    )
}

fn unicode_escape(rest: &[char]) -> Option<(char, usize)> {
    if rest.first() == Some(&'{') {
        let end = rest.iter().position(|c| *c == '}')?;
        return Some((char::from_u32(hex(&rest[1..end])?)?, end + 1));
    }
    let unit = hex(rest.get(..4)?)?;
    if !(0xd800..0xdc00).contains(&unit) {
        return Some((char::from_u32(unit)?, 4));
    }
    if rest.get(4..6) != Some(&['\\', 'u']) {
        return None;
    }
    let low = hex(rest.get(6..10)?)?;
    if !(0xdc00..0xe000).contains(&low) {
        return None;
    }
    Some((
        char::from_u32(0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00))?,
        10,
    ))
}

fn hex(digits: &[char]) -> Option<u32> {
    if digits.is_empty() || digits.len() > 8 || !digits.iter().all(char::is_ascii_hexdigit) {
        return None;
    }
    u32::from_str_radix(&digits.iter().collect::<String>(), 16).ok()
}

fn sanitize_schema_node(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sanitize_schema_node).collect()),
        Value::Object(map) => {
            let mut result = serde_json::Map::new();
            let has_items = map.contains_key("items");
            let has_enum = map.contains_key("enum");
            for (key, field) in map {
                match key.as_str() {
                    "discriminator" | "unevaluatedItems" => {}
                    "prefixItems" => {
                        if !has_items && let Some(items) = field.as_array() {
                            let converted = match items.as_slice() {
                                [] => json!({}),
                                [single] => sanitize_schema_node(single),
                                many => json!({
                                    "anyOf": many.iter().map(sanitize_schema_node).collect::<Vec<_>>()
                                }),
                            };
                            result.insert("items".to_owned(), converted);
                        }
                    }
                    "const" if !has_enum => {
                        result.insert("enum".to_owned(), Value::Array(vec![field.clone()]));
                    }
                    _ => {
                        result.insert(key.clone(), sanitize_schema_node(field));
                    }
                }
            }
            Value::Object(result)
        }
        _ => value.clone(),
    }
}

fn resolve_branch_object(
    branch: &Value,
    defs: &serde_json::Map<String, Value>,
) -> Option<serde_json::Map<String, Value>> {
    let mut current = branch.as_object()?.clone();
    let mut visited = Vec::new();
    while let Some(reference) = current
        .get("$ref")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        current.remove("$ref");
        let name = reference.strip_prefix("#/$defs/")?;
        if visited.iter().any(|seen| seen == name) {
            return None;
        }
        visited.push(name.to_owned());
        let target = defs.get(name)?.as_object()?;
        for (key, value) in target {
            current.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    Some(current)
}

fn is_disallowed_marker(value: &Value) -> bool {
    matches!(value.as_object(), Some(map) if map.len() == 1 && map.get("not") == Some(&json!({})))
}

fn push_property_variant(properties: &mut BTreeMap<String, Vec<Value>>, key: &str, value: &Value) {
    if is_disallowed_marker(value) {
        return;
    }
    let list = properties.entry(key.to_owned()).or_default();
    if !list.iter().any(|existing| existing == value) {
        list.push(value.clone());
    }
}

fn merge_all_of_branches(
    map: &mut serde_json::Map<String, Value>,
    branches: &[Value],
    defs: &serde_json::Map<String, Value>,
) {
    let mut properties: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    if let Some(existing) = map.get("properties").and_then(Value::as_object) {
        for (key, value) in existing {
            push_property_variant(&mut properties, key, value);
        }
    }
    let mut required: Vec<String> = map
        .get("required")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    for branch in branches {
        let Some(branch_map) = resolve_branch_object(branch, defs) else {
            continue;
        };
        if let Some(branch_props) = branch_map.get("properties").and_then(Value::as_object) {
            for (key, value) in branch_props {
                push_property_variant(&mut properties, key, value);
            }
        }
        if let Some(branch_req) = branch_map.get("required").and_then(Value::as_array) {
            for name in branch_req.iter().filter_map(Value::as_str) {
                if !required.iter().any(|existing| existing == name) {
                    required.push(name.to_owned());
                }
            }
        }
    }
    if !properties.is_empty() {
        let merged = properties
            .into_iter()
            .map(|(key, mut values)| {
                let value = if values.len() == 1 {
                    values.remove(0)
                } else {
                    json!({ "anyOf": values })
                };
                (key, value)
            })
            .collect();
        map.insert("properties".to_owned(), Value::Object(merged));
    }
    if !required.is_empty() {
        map.insert(
            "required".to_owned(),
            Value::Array(required.into_iter().map(Value::String).collect()),
        );
    }
}

fn flatten_object_union(
    map: &mut serde_json::Map<String, Value>,
    variants: &[Value],
    defs: &serde_json::Map<String, Value>,
) {
    let resolved = variants
        .iter()
        .filter_map(|variant| resolve_branch_object(variant, defs))
        .filter(|variant| {
            variant.get("type").and_then(Value::as_str) == Some("object")
                || variant.contains_key("properties")
        })
        .collect::<Vec<_>>();
    let mut properties: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    if let Some(existing) = map.get("properties").and_then(Value::as_object) {
        for (key, value) in existing {
            push_property_variant(&mut properties, key, value);
        }
    }
    for variant in &resolved {
        if let Some(variant_props) = variant.get("properties").and_then(Value::as_object) {
            for (key, value) in variant_props {
                push_property_variant(&mut properties, key, value);
            }
        }
    }
    let mut required: Vec<String> = map
        .get("required")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if let Some(first) = resolved.first()
        && let Some(first_required) = first.get("required").and_then(Value::as_array)
    {
        for name in first_required.iter().filter_map(Value::as_str) {
            let shared = resolved.iter().all(|variant| {
                variant
                    .get("required")
                    .and_then(Value::as_array)
                    .is_some_and(|req| req.iter().any(|item| item.as_str() == Some(name)))
            });
            if shared && !required.iter().any(|item| item == name) {
                required.push(name.to_owned());
            }
        }
    }
    let merged = properties
        .into_iter()
        .map(|(key, mut values)| {
            let value = if values.len() == 1 {
                values.remove(0)
            } else {
                json!({ "anyOf": values })
            };
            (key, value)
        })
        .collect();
    map.insert("properties".to_owned(), Value::Object(merged));
    if required.is_empty() {
        map.remove("required");
    } else {
        map.insert(
            "required".to_owned(),
            Value::Array(required.into_iter().map(Value::String).collect()),
        );
    }
    map.remove("additionalProperties");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::CancellationToken;
    use futures_channel::oneshot;

    #[test]
    fn name_map_is_deterministic_and_order_independent() {
        let long_tool =
            "mcp_very_long_external_server_namespace_with_extremely_long_operation_name";
        let map_a = NameMap::from_logical_names(
            ProviderKind::ClaudeCode,
            &["read", "shell", long_tool, "subagent"],
        )
        .unwrap();
        let map_b = NameMap::from_logical_names(
            ProviderKind::ClaudeCode,
            &["subagent", "dynamic_new_tool", long_tool, "read", "shell"],
        )
        .unwrap();
        assert_eq!(map_a.mcp_name("read"), Some("read"));
        assert_eq!(map_b.mcp_name("read"), Some("read"));
        assert_eq!(map_a.mcp_name(long_tool), map_b.mcp_name(long_tool));
        assert!(map_a.mcp_name(long_tool).unwrap().len() <= CLAUDE_MAX_MCP_TOOL_NAME);
        assert_eq!(
            map_a.logical_from_qualified("mcp__ycoding__read"),
            Some("read")
        );
        let qualified_long = map_a
            .qualified_name_for_mcp(map_a.mcp_name(long_tool).unwrap())
            .unwrap();
        assert!(qualified_long.len() <= 64);
        assert_eq!(
            map_a.logical_from_qualified(&qualified_long),
            Some(long_tool)
        );
    }

    #[test]
    fn antigravity_name_map_fits_hashed_server_prefix_within_64_chars() {
        let logical = "ycoding_app_session_guardrail_request_cancel";
        let map = NameMap::from_logical_names(ProviderKind::Antigravity, &[logical]).unwrap();
        let mcp_name = map.mcp_name(logical).unwrap();
        assert!(mcp_name.len() <= ANTIGRAVITY_MAX_MCP_TOOL_NAME);
        assert!("mcp_ycoding_867eba06_".len() + mcp_name.len() <= 64);
        assert_eq!(map.logical_from_mcp(mcp_name), Some(logical));
    }

    #[test]
    fn capability_boundary_reflects_provider_tool_and_workspace_policy() {
        let claude = ProviderKind::ClaudeCode.capability_boundary();
        assert!(claude.native_tools_disabled);
        assert!(claude.isolated_workspace);
        assert!(claude.dynamic_tool_list_changed);

        let antigravity = ProviderKind::Antigravity.capability_boundary();
        assert!(antigravity.native_tools_disabled);
        assert!(antigravity.isolated_workspace);
        assert!(!antigravity.dynamic_tool_list_changed);
        assert!(
            antigravity
                .inner_loop_owner
                .contains("provider-suspended-on-mcp-call")
        );
        assert!(
            antigravity
                .inner_loop_owner
                .contains("denied in session settings and rejected on ACP permission checks")
        );
    }

    #[test]
    fn compose_system_prompt_injects_contract_once() {
        let prompt = compose_system_prompt(
            ProviderKind::ClaudeCode,
            &["Workspace instructions".into()],
            &["read", "subagent", "skill"],
            false,
        );
        assert!(prompt.contains(DOWNSTREAM_CONTRACT));
        assert!(prompt.contains("mcp__ycoding__subagent"));
        assert!(prompt.contains("mcp__ycoding__skill"));

        let twice = compose_system_prompt(
            ProviderKind::ClaudeCode,
            std::slice::from_ref(&prompt),
            &["read"],
            false,
        );
        assert_eq!(twice.matches(DOWNSTREAM_CONTRACT).count(), 1);

        let antigravity = compose_system_prompt(
            ProviderKind::Antigravity,
            &["Workspace instructions".into()],
            &[
                "read",
                "shell",
                "ycoding_app_health_get",
                "subagent",
                "subagent_control",
                "subagent_report",
                "project",
                "skill",
            ],
            false,
        );
        assert!(
            antigravity
                .contains("You are a downstream inference provider operating within YCoding.")
        );
        assert!(antigravity.contains(ANTIGRAVITY_DOWNSTREAM_CONTRACT));
        assert!(antigravity.contains(
            "Always parallelize independent work: issue independent tool calls and launch independent subagents concurrently instead of serially."
        ));
        assert!(antigravity.contains("Never attempt to invoke Antigravity native tools"));
        assert!(antigravity.contains("Do not invoke Antigravity built-in tools"));
        assert!(antigravity.contains("ycoding_app_*"));
        assert!(antigravity.contains("mcp_ycoding_<name>"));
        assert!(antigravity.contains("mcp_ycoding_<hash>_<name>"));
        assert!(antigravity.contains("`execute` for YCoding code-mode tools"));
        assert!(antigravity.contains("`background: false`"));
        assert!(antigravity.contains("call_mcp_tool"));
        assert!(antigravity.contains("mcp_ycoding_subagent"));
        assert!(antigravity.contains("Never call Antigravity's `invoke_subagent`"));
        assert!(antigravity.contains("mcp_ycoding_subagent_control"));
        assert!(antigravity.contains("mcp_ycoding_subagent_report"));
        assert!(antigravity.contains("mcp_ycoding_project"));
        assert!(antigravity.contains("mcp_ycoding_skill"));
        assert!(antigravity.contains("ycoding_<hash>"));

        let antigravity_twice = compose_system_prompt(
            ProviderKind::Antigravity,
            std::slice::from_ref(&antigravity),
            &["read"],
            false,
        );
        assert_eq!(
            antigravity_twice
                .matches(ANTIGRAVITY_DOWNSTREAM_CONTRACT)
                .count(),
            1
        );

        let disabled = compose_system_prompt(
            ProviderKind::Antigravity,
            &["Workspace instructions".into()],
            &["read", "subagent"],
            true,
        );
        assert!(disabled.contains("Tools are disabled for this response"));
        assert!(!disabled.contains("mcp_ycoding_subagent"));

        let catalog = render_compact_tool_catalog(&[
            (
                "read".into(),
                "read".into(),
                "Read a file from disk. Extra details follow.".into(),
                json!({
                    "type": "object",
                    "properties": {
                        "filePath": {"type": "string"},
                        "limit": {"type": "integer"},
                        "offset": {"type": "integer"}
                    },
                    "required": ["filePath"]
                }),
            ),
            (
                "subagent_control".into(),
                "subagent_control".into(),
                "Control children.".into(),
                json!({
                    "type": "object",
                    "properties": {
                        "action": {"enum": ["list", "send", "cancel"]}
                    },
                    "required": ["action"]
                }),
            ),
        ]);
        assert!(catalog.contains("# YCoding MCP tool reference"));
        assert!(catalog.contains("skill://ycoding-tools/references/TOOLS.md"));
        assert!(catalog.contains(
            "- `read`(filePath: string, limit?: integer, offset?: integer) — Read a file from disk."
        ));
        assert!(catalog.contains(
            "- `subagent_control`(action: \"list\"|\"send\"|\"cancel\") — Control children."
        ));
        assert!(render_compact_tool_catalog(&[]).is_empty());
    }

    #[test]
    fn pending_batch_delivers_parallel_results_atomically() {
        let (tx1, mut rx1) = oneshot::channel();
        let (tx2, mut rx2) = oneshot::channel();
        let mut batch = PendingBatch::default();
        batch.push(
            "call_1".into(),
            Proposal {
                id: "1".into(),
                native_tool_use_id: Some("call_1".into()),
                name: "read".into(),
                arguments: json!({"path":"a.txt"}),
                cancelled: CancellationToken::new(),
                reply: tx1,
            },
        );
        batch.push(
            "call_2".into(),
            Proposal {
                id: "2".into(),
                native_tool_use_id: Some("call_2".into()),
                name: "read".into(),
                arguments: json!({"path":"b.txt"}),
                cancelled: CancellationToken::new(),
                reply: tx2,
            },
        );
        // Reject partial delivery without consuming batch
        assert!(
            batch
                .deliver_matched(
                    vec![("call_1".into(), "read".into(), ToolResultPayload::text("A"))],
                    |name| (name == "read").then_some("read"),
                )
                .is_err()
        );
        assert_eq!(batch.len(), 2);
        // Deliver both results (even out of order)
        batch
            .deliver_matched(
                vec![
                    ("call_2".into(), "read".into(), ToolResultPayload::text("B")),
                    ("call_1".into(), "read".into(), ToolResultPayload::text("A")),
                ],
                |name| (name == "read").then_some("read"),
            )
            .unwrap();
        assert!(batch.is_empty());
        assert_eq!(
            rx1.try_recv().unwrap().unwrap(),
            ToolResultPayload::text("A")
        );
        assert_eq!(
            rx2.try_recv().unwrap().unwrap(),
            ToolResultPayload::text("B")
        );
    }

    #[test]
    fn pending_batch_checks_closed_receivers_before_delivering_to_any_sibling() {
        let mut batch = PendingBatch::default();
        let mut receivers = ["live", "closed"].map(|call| {
            let (reply, receiver) = oneshot::channel();
            batch.push(
                call.into(),
                Proposal {
                    id: call.into(),
                    native_tool_use_id: Some(call.into()),
                    name: "read".into(),
                    arguments: json!({}),
                    cancelled: CancellationToken::new(),
                    reply,
                },
            );
            Some(receiver)
        });
        drop(receivers[1].take());
        let results = ["live", "closed"]
            .map(|call| (call.into(), "read".into(), ToolResultPayload::text("ok")))
            .to_vec();
        assert!(matches!(
            batch.deliver_matched(results, |_| Some("read")),
            Err(ToolDeliveryError::ReceiverGone)
        ));
        assert!(receivers[0].as_mut().unwrap().try_recv().unwrap().is_none());
    }

    #[test]
    fn tool_result_payload_preserves_structured_and_image_media() {
        let result = llm::ToolResult {
            id: "call_img".into(),
            name: "browser".into(),
            result: llm::ToolResultValue::Content(vec![
                ToolContent::Text(ycoding_schema::llm::ToolTextContent {
                    text: "Captured screenshot".into(),
                }),
                ToolContent::File(ycoding_schema::llm::ToolFileContent {
                    uri: "data:image/png;base64,iVBORw0KGgo=".into(),
                    mime: "image/png".into(),
                    name: Some("screen.png".into()),
                }),
            ]),
            cache: None,
            provider_executed: Some(false),
            provider_metadata: None,
            output: None,
        };
        let payload = ToolResultPayload::from_llm_tool_result(&result);
        match &payload {
            ToolResultPayload::Success { value, media, .. } => {
                assert_eq!(value, &Value::String("Captured screenshot".into()));
                assert_eq!(media.len(), 1);
                assert_eq!(media[0].mime_type, "image/png");
                assert_eq!(media[0].data, "iVBORw0KGgo=");
            }
            other => panic!("unexpected payload: {other:?}"),
        }
        let wire: Value =
            serde_json::from_str(&ycoding_schema::stringify_json(&payload.encode_wire())).unwrap();
        assert_eq!(ToolResultPayload::decode_wire(&wire), Some(payload));
    }

    #[test]
    fn sanitize_schema_deduplicates_union_property_variants() {
        let schema = ycoding_schema::parse_json(
            r#"{
                "anyOf": [
                    {"type":"object","properties":{"path":{"type":"string"},"mode":{"const":"a"}},"required":["path"]},
                    {"type":"object","properties":{"path":{"type":"string"},"mode":{"const":"b"}},"required":["path"]}
                ]
            }"#,
        )
        .unwrap();
        let sanitized = sanitize_input_schema(&schema, ProviderKind::ClaudeCode).unwrap();
        assert_eq!(sanitized["type"], "object");
        // Deduplicated: `path` stays a single `{"type":"string"}`, not `anyOf` with duplicates
        assert_eq!(sanitized["properties"]["path"], json!({"type": "string"}));
        assert_eq!(sanitized["required"], json!(["path"]));
    }

    fn collect_patterns(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Array(items) => items.iter().for_each(|item| collect_patterns(item, found)),
            Value::Object(map) => {
                if let Some(Value::String(pattern)) = map.get("pattern") {
                    found.push(pattern.clone());
                }
                map.values()
                    .for_each(|field| collect_patterns(field, found));
            }
            _ => {}
        }
    }

    fn sanitize_contract(contract: &str, kind: ProviderKind) -> Value {
        let contract: Value = serde_json::from_str(contract).unwrap();
        let schema = contract.get("inputSchema").unwrap_or(&contract);
        sanitize_input_schema(
            &ycoding_schema::parse_json(&schema.to_string()).unwrap(),
            kind,
        )
        .unwrap()
    }

    #[test]
    fn re2_pattern_translates_or_drops_ecmascript_only_syntax() {
        for (source, expected) in [
            (r"^[^\u0000-\u001f\u007f]*$", Some(r"^[^\x00-\x1f\x7f]*$")),
            (r"^\u00E9+$", Some(r"^\xe9+$")),
            (r"^[\u202a-\u202e]$", Some(r"^[\x{202a}-\x{202e}]$")),
            (r"^\ud83d\ude00$", Some(r"^\x{1f600}$")),
            (r"^\u{1F600}$", Some(r"^\x{1f600}$")),
            (r"^\ud83d$", None),
            (r"^\ude00$", None),
            (r"^\u12$", None),
            (r"^\u{110000}$", None),
            (r"^(?!index$)[a-z]+$", None),
            (r"^(?=a)a$", None),
            (r"(?<=a)b", None),
            (r"(?<!a)b", None),
            (r"^(a)\1$", None),
            (r"^(?<n>a)\k<n>$", None),
            (r"^\cJ$", None),
            (r"^a{0,1001}$", None),
            (r"^a{1001,}$", None),
            (r"^a{99999999999}$", None),
            (r"^a{0,1000}$", Some(r"^a{0,1000}$")),
            (r"^[(?!]$", Some(r"^[(?!]$")),
            (r"^[a{5000}]$", Some(r"^[a{5000}]$")),
            (r"^\(?!a$", Some(r"^\(?!a$")),
            (r"^a{x}$", Some(r"^a{x}$")),
            (
                r"^https?:\/\/(?:\[[0-9A-Fa-f:.]+\]|[^/?#@:\s\\]+)(?::[0-9]{1,5})?$",
                Some(r"^https?:\/\/(?:\[[0-9A-Fa-f:.]+\]|[^/?#@:\s\\]+)(?::[0-9]{1,5})?$"),
            ),
        ] {
            assert_eq!(re2_pattern(source).as_deref(), expected, "{source}");
        }
    }

    #[test]
    fn antigravity_sanitizer_rewrites_pattern_keywords_without_touching_other_providers() {
        let schema = ycoding_schema::parse_json(
            r#"{"type":"object","properties":{
                "text":{"type":"string","pattern":"^[^\\u0000-\\u001f]*$"},
                "id":{"type":"string","pattern":"^(?!index$)[a-z]+$"},
                "pattern":{"type":"string","description":"Regex to search for"}
            },"patternProperties":{"^\\u0061":{"type":"string"},"^(?=a)":{"type":"string"}}}"#,
        )
        .unwrap();
        let antigravity = sanitize_input_schema(&schema, ProviderKind::Antigravity).unwrap();
        assert_eq!(
            antigravity["properties"]["text"]["pattern"],
            r"^[^\x00-\x1f]*$"
        );
        assert_eq!(
            antigravity["properties"]["id"],
            json!({"type":"string","pattern":"^[a-z]+$","allOf":[{"not":{"pattern":"^index$"}}]})
        );
        assert_eq!(
            antigravity["properties"]["pattern"],
            json!({"type":"string","description":"Regex to search for"})
        );
        assert_eq!(
            antigravity["patternProperties"],
            json!({r"^\x61": {"type":"string"}, "^(?=a)": {"type":"string"}})
        );
        let claude = sanitize_input_schema(&schema, ProviderKind::ClaudeCode).unwrap();
        assert_eq!(
            claude["properties"]["text"]["pattern"],
            r"^[^\u0000-\u001f]*$"
        );
        assert_eq!(claude["properties"]["id"]["pattern"], r"^(?!index$)[a-z]+$");
    }

    #[test]
    fn antigravity_interaction_schema_stays_strict_in_re2_syntax() {
        let sanitized = sanitize_contract(
            include_str!("../../tools/builtin/interaction.tool.json"),
            ProviderKind::Antigravity,
        );
        let mut patterns = Vec::new();
        collect_patterns(&sanitized, &mut patterns);
        assert!(
            patterns
                .iter()
                .any(|pattern| pattern == r"^[^\x00-\x1f\x7f]*$")
        );
        assert!(patterns.iter().all(|pattern| !pattern.contains(r"\u")));
        let uuid = "123e4567-e89b-42d3-a456-426614174000";
        for (definition, action) in [
            ("Interaction.ChromeAction", "chrome"),
            ("Interaction.MacOSAction", "macos"),
        ] {
            let validator = jsonschema::options()
                .offline()
                .build(&json!({
                    "$ref": format!("#/$defs/{definition}"),
                    "$defs": sanitized["$defs"],
                }))
                .unwrap();
            let fill = |text: &str| {
                json!({
                    "platform": action,
                    "type": if action == "chrome" { "fill" } else { "setValue" },
                    "elementID": uuid,
                    "text": text,
                })
            };
            for accepted in [
                "",
                "plain",
                "h\u{e9}llo w\u{f6}rld",
                "日本語のテキスト",
                "emoji 😀",
                "\u{85}\u{2028}",
            ] {
                assert!(
                    validator.is_valid(&fill(accepted)),
                    "{definition}: {accepted:?}"
                );
            }
            for rejected in [
                "\u{0}",
                "a\u{1f}b",
                "\u{7f}",
                "tab\there",
                "line\nbreak",
                "cr\r",
            ] {
                assert!(
                    !validator.is_valid(&fill(rejected)),
                    "{definition}: {rejected:?}"
                );
            }
        }
    }

    #[test]
    fn antigravity_memory_schema_advertises_only_re2_patterns_with_every_restriction() {
        let source = include_str!("../../tools/builtin/memory.input-schema.json");
        let emitted = sanitize_contract(source, ProviderKind::Antigravity);
        let catalog = jsonschema::options().offline().build(&emitted).unwrap();
        for (id, valid) in [
            ("a/b", true),
            ("a/index", false),
            ("log", false),
            ("a\u{1}b", false),
        ] {
            assert_eq!(
                catalog.is_valid(&json!({"action": "read", "id": id})),
                valid,
                "{id:?}"
            );
        }
        let mut advertised = Vec::new();
        collect_patterns(&emitted, &mut advertised);
        let mut canonical = Vec::new();
        collect_patterns(
            &sanitize_contract(source, ProviderKind::ClaudeCode),
            &mut canonical,
        );
        let negated = canonical
            .iter()
            .filter(|pattern| pattern.starts_with("^(?!"))
            .count();
        assert!(negated > 0);
        assert_eq!(advertised.len(), canonical.len() + negated);
        assert!(advertised.iter().any(|pattern| pattern == "^[a-f0-9]{64}$"));
        for pattern in &advertised {
            for unsupported in ["(?!", "(?=", "(?<", r"\u"] {
                assert!(!pattern.contains(unsupported), "{pattern}");
            }
        }
    }

    #[test]
    fn antigravity_memory_id_restriction_is_exactly_the_canonical_pattern() {
        let schema: Value =
            serde_json::from_str(include_str!("../../tools/builtin/memory.input-schema.json"))
                .unwrap();
        let mut canonical = Vec::new();
        collect_patterns(&schema, &mut canonical);
        canonical.retain(|pattern| pattern.starts_with("^(?!"));
        canonical.sort();
        canonical.dedup();
        assert_eq!(canonical.len(), 2);
        let ids = [
            "a",
            "a/b",
            "a-b_c/d1",
            "index",
            "log",
            "a/index",
            "index/a",
            "a/log/b",
            "a/log",
            "indexes",
            "my-log",
            "log2/a",
            "a/index/",
            "a//b",
            "/a",
            "a/",
            "",
            "Abc",
            "a.b",
            ".hidden",
            "a/.hidden",
            "a\\b",
            "a\u{1}b",
            "a\nb",
            "index\n",
            "a\n/index",
            "a\r/log",
            "a\u{2028}/index",
            "a\u{2029}/log",
            "a\n",
            "é",
            "日本/語",
            "trash/a",
            "a b",
        ];
        for pattern in canonical {
            let mut rewritten = json!({"type": "string", "pattern": pattern});
            portable_patterns(&mut rewritten);
            assert!(
                rewritten["allOf"][0]["not"]["pattern"].is_string(),
                "{pattern}"
            );
            let advertised = jsonschema::options().offline().build(&rewritten).unwrap();
            let mut original =
                crate::regexp::RegExp::new(&pattern.encode_utf16().collect::<Vec<_>>(), "u")
                    .unwrap();
            for id in ids {
                let expected = original
                    .test(
                        &id.encode_utf16().collect::<Vec<_>>(),
                        &mut crate::regexp::Budget::unlimited(),
                    )
                    .unwrap();
                assert_eq!(
                    advertised.is_valid(&json!(id)),
                    expected,
                    "{pattern} {id:?}"
                );
            }
        }
    }

    #[test]
    fn antigravity_todowrite_inlines_nested_refs_and_renders_compact_item_fields() {
        let contract: Value =
            serde_json::from_str(include_str!("../../tools/builtin/todowrite.tool.json")).unwrap();
        let input = sanitize_input_schema(
            &ycoding_schema::parse_json(&contract["inputSchema"].to_string()).unwrap(),
            ProviderKind::Antigravity,
        )
        .unwrap();
        let items = &input["properties"]["todos"]["items"];
        assert_eq!(items["type"], "object");
        assert!(items.get("$ref").is_none(), "{items}");
        assert_eq!(items["required"], json!(["content", "status", "priority"]));
        let output = sanitize_output_schema(
            &ycoding_schema::parse_json(&contract["outputSchema"].to_string()).unwrap(),
        )
        .unwrap();
        assert_eq!(output["properties"]["todos"]["items"]["type"], "object");
        assert!(output["properties"]["todos"]["items"].get("$ref").is_none());

        let catalog = render_compact_tool_catalog(&[(
            "todowrite".into(),
            "todowrite".into(),
            contract["description"].as_str().unwrap().into(),
            input,
        )]);
        assert!(
            catalog.contains(
                "- `todowrite`(todos: {content: string, priority: \"high\"|\"medium\"|\"low\", status: \"pending\"|\"in_progress\"|\"completed\"|\"cancelled\"}[])"
            ),
            "{catalog}"
        );
    }
}
