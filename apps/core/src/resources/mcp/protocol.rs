use http::header::{HeaderName, HeaderValue};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::{Map, Value, json};
use std::{borrow::Cow, collections::HashSet, fmt, sync::Arc};

pub(crate) const JSONRPC_VERSION: &str = "2.0";
pub(crate) const MODERN_VERSION: &str = "2026-07-28";
#[cfg(unix)]
pub(crate) const KNOWN_SERVER_VERSIONS: [&str; 5] = [
    "2024-11-05",
    "2025-03-26",
    "2025-06-18",
    "2025-11-25",
    "2026-07-28",
];

pub(crate) const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub(crate) const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
pub(crate) const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
pub(crate) const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
pub(crate) const META_SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";

pub(crate) const HEADER_SESSION_ID: &str = "Mcp-Session-Id";
pub(crate) const HEADER_LAST_EVENT_ID: &str = "Last-Event-Id";
pub(crate) const HEADER_MCP_PROTOCOL_VERSION: &str = "MCP-Protocol-Version";
pub(crate) const EVENT_STREAM_MIME_TYPE: &str = "text/event-stream";
pub(crate) const JSON_MIME_TYPE: &str = "application/json";

const HEADER_MCP_METHOD: &str = "Mcp-Method";
const HEADER_MCP_NAME: &str = "Mcp-Name";
const HEADER_MCP_PARAM_PREFIX: &str = "Mcp-Param-";

const BASE64_HEADER_PREFIX: &str = "=?base64?";
const BASE64_HEADER_SUFFIX: &str = "?=";
const NAME_FROM_NAME: &[&str] = &["tools/call", "prompts/get"];
const NAME_FROM_URI: &[&str] = &[
    "resources/read",
    "resources/subscribe",
    "resources/unsubscribe",
];
const NAME_FROM_TASK_ID: &[&str] = &["tasks/get", "tasks/update", "tasks/cancel"];
const RESERVED_HEADERS: &[&str] = &[
    "accept",
    HEADER_SESSION_ID,
    HEADER_MCP_PROTOCOL_VERSION,
    HEADER_LAST_EVENT_ID,
];

pub(crate) fn has_initialize(version: &str) -> bool {
    version < MODERN_VERSION
}

pub(crate) fn is_modern(version: &str) -> bool {
    version >= MODERN_VERSION
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum RequestId {
    Number(i64),
    String(Arc<str>),
}

impl RequestId {
    pub(crate) fn numeric_string_value(&self) -> Option<i64> {
        let Self::String(raw) = self else {
            return None;
        };
        let parsed = raw.parse::<i64>().ok()?;
        (parsed.to_string() == raw.as_ref()).then_some(parsed)
    }

    pub(crate) fn matches_response_id(&self, other: &Self) -> bool {
        self == other
            || match (self, other) {
                (Self::Number(expected), other) => other.numeric_string_value() == Some(*expected),
                (expected, Self::Number(actual)) => {
                    expected.numeric_string_value() == Some(*actual)
                }
                _ => false,
            }
    }

    pub(crate) fn to_json_value(&self) -> Value {
        match self {
            Self::Number(n) => json!(n),
            Self::String(s) => Value::String(s.to_string()),
        }
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(n) => write!(f, "{n}"),
            Self::String(s) => f.write_str(s),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct ErrorCode(pub i32);

impl ErrorCode {
    pub(crate) const INVALID_REQUEST: Self = Self(-32600);
    pub(crate) const METHOD_NOT_FOUND: Self = Self(-32601);
    pub(crate) const INVALID_PARAMS: Self = Self(-32602);
    pub(crate) const INTERNAL_ERROR: Self = Self(-32603);
    #[cfg(unix)]
    pub(crate) const RESOURCE_NOT_FOUND: Self = Self(-32002);
    pub(crate) const HEADER_MISMATCH: Self = Self(-32020);
    pub(crate) const MISSING_REQUIRED_CLIENT_CAPABILITY: Self = Self(-32021);
    pub(crate) const UNSUPPORTED_PROTOCOL_VERSION: Self = Self(-32022);
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ErrorData {
    pub code: ErrorCode,
    pub message: Cow<'static, str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl ErrorData {
    pub(crate) fn new(
        code: ErrorCode,
        message: impl Into<Cow<'static, str>>,
        data: Option<Value>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            data,
        }
    }

    pub(crate) fn invalid_request(
        message: impl Into<Cow<'static, str>>,
        data: Option<Value>,
    ) -> Self {
        Self::new(ErrorCode::INVALID_REQUEST, message, data)
    }

    #[cfg(unix)]
    pub(crate) fn invalid_params(
        message: impl Into<Cow<'static, str>>,
        data: Option<Value>,
    ) -> Self {
        Self::new(ErrorCode::INVALID_PARAMS, message, data)
    }

    pub(crate) fn internal_error(
        message: impl Into<Cow<'static, str>>,
        data: Option<Value>,
    ) -> Self {
        Self::new(ErrorCode::INTERNAL_ERROR, message, data)
    }

    #[cfg(unix)]
    pub(crate) fn resource_not_found(
        message: impl Into<Cow<'static, str>>,
        data: Option<Value>,
    ) -> Self {
        Self::new(ErrorCode::RESOURCE_NOT_FOUND, message, data)
    }

    #[cfg(unix)]
    pub(crate) fn unsupported_protocol_version(requested: &str, supported: &[&str]) -> Self {
        Self::new(
            ErrorCode::UNSUPPORTED_PROTOCOL_VERSION,
            format!("Unsupported protocol version: {requested}"),
            Some(json!({
                "requested": requested,
                "supported": supported,
            })),
        )
    }

    pub(crate) fn transport_closed(message: impl Into<Cow<'static, str>>) -> Self {
        Self::internal_error(message, None)
    }
}

impl fmt::Display for ErrorData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.0, self.message)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JsonRpcRequest {
    pub id: RequestId,
    pub method: String,
    pub params: Option<Value>,
    pub app_read: bool,
    pub related: Option<RequestId>,
}

impl JsonRpcRequest {
    pub(crate) fn meta(&self) -> Option<&Map<String, Value>> {
        self.params.as_ref()?.get("_meta")?.as_object()
    }

    pub(crate) fn protocol_version_meta(&self) -> Option<&str> {
        self.meta()?.get(META_PROTOCOL_VERSION)?.as_str()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JsonRpcNotification {
    pub method: String,
    pub params: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JsonRpcResponse {
    pub id: RequestId,
    pub result: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JsonRpcError {
    pub id: Option<RequestId>,
    pub error: ErrorData,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JsonRpcMessage {
    Request(JsonRpcRequest),
    Notification(JsonRpcNotification),
    Response(JsonRpcResponse),
    Error(JsonRpcError),
}

pub(crate) type ClientJsonRpcMessage = JsonRpcMessage;
pub(crate) type ServerJsonRpcMessage = JsonRpcMessage;

impl JsonRpcMessage {
    pub(crate) fn request(id: RequestId, method: impl Into<String>, params: Option<Value>) -> Self {
        Self::Request(JsonRpcRequest {
            id,
            method: method.into(),
            params,
            app_read: false,
            related: None,
        })
    }

    pub(crate) fn notification(method: impl Into<String>, params: Option<Value>) -> Self {
        Self::Notification(JsonRpcNotification {
            method: method.into(),
            params,
        })
    }

    pub(crate) fn response(id: RequestId, result: Value) -> Self {
        Self::Response(JsonRpcResponse { id, result })
    }

    pub(crate) fn error(error: ErrorData, id: Option<RequestId>) -> Self {
        Self::Error(JsonRpcError { id, error })
    }
}

impl Serialize for JsonRpcMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = Map::new();
        map.insert("jsonrpc".into(), Value::String(JSONRPC_VERSION.to_owned()));
        match self {
            Self::Request(req) => {
                map.insert("id".into(), req.id.to_json_value());
                map.insert("method".into(), Value::String(req.method.clone()));
                if let Some(params) = &req.params {
                    map.insert("params".into(), params.clone());
                }
            }
            Self::Notification(notif) => {
                map.insert("method".into(), Value::String(notif.method.clone()));
                if let Some(params) = &notif.params {
                    map.insert("params".into(), params.clone());
                }
            }
            Self::Response(resp) => {
                map.insert("id".into(), resp.id.to_json_value());
                map.insert("result".into(), resp.result.clone());
            }
            Self::Error(err) => {
                if let Some(id) = &err.id {
                    map.insert("id".into(), id.to_json_value());
                }
                let error_value =
                    serde_json::to_value(&err.error).map_err(serde::ser::Error::custom)?;
                map.insert("error".into(), error_value);
            }
        }
        Value::Object(map).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for JsonRpcMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut map = Map::<String, Value>::deserialize(deserializer)?;
        match map.get("jsonrpc").and_then(Value::as_str) {
            Some(JSONRPC_VERSION) => {}
            _ => return Err(de::Error::custom("missing or invalid jsonrpc version")),
        }
        if let Some(error_value) = map.remove("error") {
            let error =
                serde_json::from_value::<ErrorData>(error_value).map_err(de::Error::custom)?;
            let id = match map.remove("id") {
                Some(Value::Null) | None => None,
                Some(value) => {
                    Some(serde_json::from_value::<RequestId>(value).map_err(de::Error::custom)?)
                }
            };
            return Ok(Self::Error(JsonRpcError { id, error }));
        }
        if let Some(result) = map.remove("result") {
            let id_value = map
                .remove("id")
                .ok_or_else(|| de::Error::missing_field("id"))?;
            if id_value.is_null() {
                return Err(de::Error::custom("response id cannot be null"));
            }
            let id = serde_json::from_value::<RequestId>(id_value).map_err(de::Error::custom)?;
            return Ok(Self::Response(JsonRpcResponse { id, result }));
        }
        if let Some(method_value) = map.remove("method") {
            let Value::String(method) = method_value else {
                return Err(de::Error::custom("method must be a string"));
            };
            let params = map.remove("params").filter(|value| !value.is_null());
            return match map.remove("id") {
                Some(id_value) if !id_value.is_null() => {
                    let id =
                        serde_json::from_value::<RequestId>(id_value).map_err(de::Error::custom)?;
                    Ok(Self::Request(JsonRpcRequest {
                        id,
                        method,
                        params,
                        app_read: false,
                        related: None,
                    }))
                }
                _ => Ok(Self::Notification(JsonRpcNotification { method, params })),
            };
        }
        Err(de::Error::custom(
            "JSON-RPC message must contain method, result, or error",
        ))
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Implementation {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icons: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website_url: Option<String>,
}

#[cfg(unix)]
impl Implementation {
    pub(crate) fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClientConfig {
    pub protocol_version: String,
    pub capabilities: Value,
    pub client_info: Implementation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CacheScope {
    Public,
    Private,
}

fn deserialize_complete<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let value = String::deserialize(deserializer)?;
    if value == "complete" {
        Ok(value)
    } else {
        Err(de::Error::custom(format!(
            "expected resultType \"complete\", got \"{value}\""
        )))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoverResult {
    #[serde(deserialize_with = "deserialize_complete")]
    pub result_type: String,
    pub supported_versions: Vec<String>,
    pub capabilities: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    pub ttl_ms: u64,
    pub cache_scope: CacheScope,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InitializeResult {
    pub protocol_version: String,
    pub capabilities: Value,
    pub server_info: Implementation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ServerPeerInfo {
    pub protocol_version: String,
    pub capabilities: Value,
    pub server_info: Implementation,
    pub instructions: Option<String>,
}

impl ServerPeerInfo {
    pub(crate) fn from_initialize(result: InitializeResult) -> Self {
        Self {
            protocol_version: result.protocol_version,
            capabilities: result.capabilities,
            server_info: result.server_info,
            instructions: result.instructions,
        }
    }

    pub(crate) fn from_discover(selected_version: String, result: DiscoverResult) -> Self {
        let server_info = result
            .meta
            .as_ref()
            .and_then(|meta| meta.get(META_SERVER_INFO))
            .and_then(|value| serde_json::from_value::<Implementation>(value.clone()).ok())
            .unwrap_or_default();
        Self {
            protocol_version: selected_version,
            capabilities: result.capabilities,
            server_info,
            instructions: result.instructions,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubscriptionFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools_list_changed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompts_list_changed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources_list_changed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_subscriptions: Option<Vec<String>>,
}

impl SubscriptionFilter {
    pub(crate) fn is_subset_of(&self, requested: &Self) -> bool {
        if self.tools_list_changed == Some(true) && requested.tools_list_changed != Some(true) {
            return false;
        }
        if self.prompts_list_changed == Some(true) && requested.prompts_list_changed != Some(true) {
            return false;
        }
        if self.resources_list_changed == Some(true)
            && requested.resources_list_changed != Some(true)
        {
            return false;
        }
        if let Some(accepted_uris) = &self.resource_subscriptions {
            let Some(requested_uris) = &requested.resource_subscriptions else {
                return accepted_uris.is_empty();
            };
            if accepted_uris
                .iter()
                .any(|uri| !requested_uris.contains(uri))
            {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolAnnotations {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Tool {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub input_schema: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Arc<Map<String, Value>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<Map<String, Value>>,
}

#[cfg(unix)]
impl Tool {
    pub(crate) fn new(name: String, description: String, input_schema: Map<String, Value>) -> Self {
        Self {
            name,
            description: Some(description),
            input_schema,
            output_schema: None,
            annotations: None,
            meta: None,
        }
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Resource {
    pub uri: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[cfg(unix)]
impl Resource {
    pub(crate) fn new(uri: String, name: String) -> Self {
        Self {
            uri,
            name,
            title: None,
            description: None,
            mime_type: None,
            size: None,
        }
    }

    pub(crate) fn with_title(mut self, title: String) -> Self {
        self.title = Some(title);
        self
    }

    pub(crate) fn with_description(mut self, description: String) -> Self {
        self.description = Some(description);
        self
    }

    pub(crate) fn with_mime_type(mut self, mime_type: impl Into<String>) -> Self {
        self.mime_type = Some(mime_type.into());
        self
    }

    pub(crate) fn with_size(mut self, size: u64) -> Self {
        self.size = Some(size);
        self
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
}

#[cfg(unix)]
impl ContentBlock {
    pub(crate) fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub(crate) fn image(data: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Self::Image {
            data: data.into(),
            mime_type: mime_type.into(),
        }
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CallToolResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_type: Option<String>,
    #[serde(default)]
    pub content: Vec<ContentBlock>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

#[cfg(unix)]
impl CallToolResult {
    pub(crate) fn success(content: Vec<ContentBlock>) -> Self {
        Self {
            result_type: Some("complete".into()),
            content,
            structured_content: None,
            is_error: Some(false),
        }
    }

    pub(crate) fn error(content: Vec<ContentBlock>) -> Self {
        Self {
            result_type: Some("complete".into()),
            content,
            structured_content: None,
            is_error: Some(true),
        }
    }
}

#[cfg(unix)]
pub(crate) fn missing_required_request_meta(
    meta: Option<&Map<String, Value>>,
) -> Vec<&'static str> {
    let mut missing = Vec::new();
    let has_version = meta
        .and_then(|m| m.get(META_PROTOCOL_VERSION))
        .and_then(Value::as_str)
        .is_some();
    if !has_version {
        missing.push(META_PROTOCOL_VERSION);
    }
    let has_capabilities = meta
        .and_then(|m| m.get(META_CLIENT_CAPABILITIES))
        .is_some_and(Value::is_object);
    if !has_capabilities {
        missing.push(META_CLIENT_CAPABILITIES);
    }
    missing
}

pub(crate) fn validate_custom_header(name: &HeaderName) -> Result<(), String> {
    if RESERVED_HEADERS
        .iter()
        .any(|reserved| name.as_str().eq_ignore_ascii_case(reserved))
    {
        if name
            .as_str()
            .eq_ignore_ascii_case(HEADER_MCP_PROTOCOL_VERSION)
        {
            return Ok(());
        }
        return Err(name.to_string());
    }
    Ok(())
}

fn is_tchar(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '-'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
        )
}

fn reject_nested_annotations(schema: &Value, path: &str) -> Result<(), String> {
    if let Some(Value::Object(nested)) = schema.get("properties") {
        for (key, value) in nested {
            if value.get("x-mcp-header").is_some() {
                return Err(format!(
                    "property `{path}.{key}`: x-mcp-header is not supported on nested properties"
                ));
            }
            reject_nested_annotations(value, &format!("{path}.{key}"))?;
        }
    }
    Ok(())
}

pub(crate) fn validate_param_header_annotations(
    input_schema: &Map<String, Value>,
) -> Result<(), String> {
    let Some(Value::Object(props)) = input_schema.get("properties") else {
        return Ok(());
    };
    let mut seen = HashSet::new();
    for (prop, schema) in props {
        reject_nested_annotations(schema, prop)?;
        let Some(raw) = schema.get("x-mcp-header") else {
            continue;
        };
        let Value::String(header) = raw else {
            return Err(format!("property `{prop}`: x-mcp-header must be a string"));
        };
        if header.is_empty() {
            return Err(format!("property `{prop}`: x-mcp-header must not be empty"));
        }
        if !header.chars().all(is_tchar) {
            return Err(format!(
                "property `{prop}`: x-mcp-header `{header}` is not a valid HTTP token"
            ));
        }
        if !seen.insert(header.to_ascii_lowercase()) {
            return Err(format!(
                "property `{prop}`: duplicate x-mcp-header `{header}` (case-insensitive)"
            ));
        }
        match schema.get("type").and_then(Value::as_str) {
            Some("string" | "integer" | "boolean") => {}
            other => {
                return Err(format!(
                    "property `{prop}`: x-mcp-header requires a primitive type (string/integer/boolean), got {other:?}"
                ));
            }
        }
    }
    Ok(())
}

fn requires_base64(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let bytes = value.as_bytes();
    if matches!(bytes.first(), Some(b' ' | b'\t')) || matches!(bytes.last(), Some(b' ' | b'\t')) {
        return true;
    }
    if value
        .chars()
        .any(|c| (c as u32) < 0x20 || (c as u32) > 0x7E)
    {
        return true;
    }
    value.starts_with(BASE64_HEADER_PREFIX) && value.ends_with(BASE64_HEADER_SUFFIX)
}

fn encode_header_value(value: &str) -> String {
    if requires_base64(value) {
        format!(
            "{BASE64_HEADER_PREFIX}{}{BASE64_HEADER_SUFFIX}",
            super::skills::encode_base64(value.as_bytes(), false)
        )
    } else {
        value.to_owned()
    }
}

fn extract_name(method: &str, params: Option<&Value>) -> Option<String> {
    let params = params?;
    let key = if NAME_FROM_NAME.contains(&method) {
        "name"
    } else if NAME_FROM_URI.contains(&method) {
        "uri"
    } else if NAME_FROM_TASK_ID.contains(&method) {
        "taskId"
    } else {
        return None;
    };
    params.get(key)?.as_str().map(str::to_owned)
}

fn primitive_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn param_header_annotations(input_schema: &Map<String, Value>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(Value::Object(props)) = input_schema.get("properties") {
        for (prop, schema) in props {
            if let Some(Value::String(header)) = schema.get("x-mcp-header")
                && !header.is_empty()
            {
                out.push((prop.clone(), header.clone()));
            }
        }
    }
    out
}

pub(crate) fn standard_request_headers(
    request: &Value,
    tool_schema: Option<&Map<String, Value>>,
) -> Vec<(HeaderName, HeaderValue)> {
    let mut out = Vec::new();
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return out;
    };
    let params = request.get("params");

    let mut push = |name: &str, value: &str| {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            out.push((name, value));
        }
    };

    push(HEADER_MCP_METHOD, method);
    if let Some(name) = extract_name(method, params) {
        push(HEADER_MCP_NAME, &encode_header_value(&name));
    }
    if method == "tools/call"
        && let (Some(schema), Some(arguments)) =
            (tool_schema, params.and_then(|p| p.get("arguments")))
    {
        for (prop, header) in param_header_annotations(schema) {
            let Some(arg) = arguments.get(&prop) else {
                continue;
            };
            let Some(encoded) = primitive_to_string(arg).map(|s| encode_header_value(&s)) else {
                continue;
            };
            push(&format!("{HEADER_MCP_PARAM_PREFIX}{header}"), &encoded);
        }
    }
    out
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SseEvent {
    pub data: Option<String>,
    pub id: Option<String>,
    pub retry: Option<u64>,
}

pub(crate) struct SseDecoder {
    line: Vec<u8>,
    data: Vec<String>,
    id: Option<String>,
    retry: Option<u64>,
    has_fields: bool,
    event_bytes: usize,
    max_event_size: usize,
    after_cr: bool,
    first_line: bool,
}

impl SseDecoder {
    pub(crate) fn new(max_event_size: usize) -> Self {
        Self {
            line: Vec::new(),
            data: Vec::new(),
            id: None,
            retry: None,
            has_fields: false,
            event_bytes: 0,
            max_event_size,
            after_cr: false,
            first_line: false,
        }
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, String> {
        let mut events = Vec::new();
        for &byte in bytes {
            if self.after_cr {
                self.after_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }
            self.event_bytes = self.event_bytes.saturating_add(1);
            if self.event_bytes > self.max_event_size {
                return Err(format!(
                    "SSE event exceeded maximum size of {} bytes",
                    self.max_event_size
                ));
            }
            if matches!(byte, b'\r' | b'\n') {
                self.complete_line(&mut events);
                self.after_cr = byte == b'\r';
            } else {
                self.line.push(byte);
            }
        }
        Ok(events)
    }

    fn complete_line(&mut self, events: &mut Vec<SseEvent>) {
        let decoded = String::from_utf8_lossy(&self.line);
        let line = if !self.first_line {
            self.first_line = true;
            decoded.trim_start_matches('\u{feff}')
        } else {
            &decoded
        };
        if line.is_empty() {
            self.event_bytes = 0;
            if self.has_fields {
                events.push(SseEvent {
                    data: (!self.data.is_empty()).then(|| self.data.join("\n")),
                    id: self.id.take(),
                    retry: self.retry.take(),
                });
                self.data.clear();
                self.has_fields = false;
            }
        } else if !line.starts_with(':') {
            let (field, value) = match line.split_once(':') {
                Some((field, rest)) => (field, rest.strip_prefix(' ').unwrap_or(rest)),
                None => (line, ""),
            };
            match field {
                "data" => {
                    self.data.push(value.to_owned());
                    self.has_fields = true;
                }
                "id" => {
                    if !value.contains('\0') {
                        self.id = Some(value.to_owned());
                        self.has_fields = true;
                    }
                }
                "retry" => {
                    if let Ok(ms) = value.parse::<u64>() {
                        self.retry = Some(ms);
                        self.has_fields = true;
                    }
                }
                "event" => {
                    self.has_fields = true;
                }
                _ => {}
            }
        }
        self.line.clear();
    }
}
