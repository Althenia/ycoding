#[cfg(unix)]
mod skills;

use crate::{exec::CancellationToken, resources::downstream::ToolResultPayload};
#[cfg(unix)]
use crate::{
    exec::{JoinSet, MissedTickBehavior, TaskHandle, interval, spawn, spawn_local, timeout},
    resources::mcp::protocol::{
        CacheScope, CallToolResult, ContentBlock, DiscoverResult, ErrorCode, ErrorData,
        Implementation, JsonRpcMessage, JsonRpcRequest, KNOWN_SERVER_VERSIONS, META_SERVER_INFO,
        RequestId, Tool, has_initialize, is_modern, missing_required_request_meta,
    },
};
#[cfg(unix)]
use compio::{
    BufResult,
    buf::IoBufMut,
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};
use futures_channel::oneshot;
#[cfg(unix)]
use futures_util::FutureExt;
#[cfg(unix)]
use see::sync as watch;
#[cfg(unix)]
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    os::unix::fs::DirBuilderExt,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use std::{
    io,
    path::{Path, PathBuf},
};
use ycoding_ai::llm::ToolDefinition;

pub struct Relay {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

pub struct Proposal {
    pub id: String,
    pub native_tool_use_id: Option<String>,
    pub name: String,
    pub arguments: serde_json::Value,
    pub cancelled: CancellationToken,
    pub(crate) reply: oneshot::Sender<ToolResultPayload>,
}

impl Proposal {
    pub fn reply_value(self, value: serde_json::Value) -> Result<(), serde_json::Value> {
        self.reply
            .send(ToolResultPayload::value(value))
            .map_err(|payload| match payload {
                ToolResultPayload::Success { value, .. } => value,
                ToolResultPayload::Error(message) => serde_json::Value::String(message),
            })
    }

    pub fn reply_error(self, message: impl Into<String>) -> Result<(), String> {
        self.reply
            .send(ToolResultPayload::error(message))
            .map_err(|payload| match payload {
                ToolResultPayload::Error(message) => message,
                ToolResultPayload::Success { value, .. } => value.to_string(),
            })
    }
}

pub struct Bridge {
    relay: Relay,
    proposals: async_channel::Receiver<Proposal>,
    #[cfg(unix)]
    catalog: Arc<RwLock<Arc<Catalog>>>,
    #[cfg(unix)]
    peers: Arc<Mutex<BTreeMap<u64, ServerPeer>>>,
    #[cfg(unix)]
    style: skills::ProviderStyle,
    #[cfg(unix)]
    task: TaskHandle<()>,
    #[cfg(unix)]
    directory: PathBuf,
}

#[cfg(unix)]
struct Catalog {
    tools: BTreeMap<String, Tool>,
    validators: BTreeMap<String, jsonschema::Validator>,
    output_validators: BTreeMap<String, jsonschema::Validator>,
    skills: skills::SkillCatalog,
    digest: [u8; 32],
}

#[cfg(unix)]
impl Catalog {
    fn build(
        definitions: &[(Option<&str>, &ToolDefinition)],
        style: skills::ProviderStyle,
    ) -> io::Result<Self> {
        let claude_hints = style == skills::ProviderStyle::Claude;
        let mut tools = BTreeMap::new();
        let mut validators = BTreeMap::new();
        let mut output_validators = BTreeMap::new();
        let mut skill_tools = Vec::with_capacity(definitions.len());
        for (logical_name, definition) in definitions {
            let name = definition
                .name
                .as_str()
                .ok_or_else(|| io::Error::other("Invalid tool name"))?
                .to_owned();
            let description = definition
                .description
                .as_str()
                .ok_or_else(|| io::Error::other("Invalid tool description"))?
                .to_owned();
            let schema: serde_json::Value =
                serde_json::from_str(&ycoding_schema::stringify_json(&definition.input_schema))
                    .map_err(io::Error::other)?;
            let schema_map = schema
                .as_object()
                .ok_or_else(|| io::Error::other("Tool schema must be an object"))?
                .clone();
            let validator = jsonschema::options()
                .offline()
                .build(&schema)
                .map_err(io::Error::other)?;
            validators.insert(name.clone(), validator);
            let mut tool = Tool::new(name.clone(), description.clone(), schema_map);
            tool.annotations = Some(crate::resources::downstream::annotate_tool(
                logical_name.unwrap_or(&name),
                definition,
            ));
            if claude_hints {
                let mut meta = serde_json::Map::new();
                meta.insert("anthropic/alwaysLoad".into(), serde_json::Value::Bool(true));
                meta.insert(
                    "anthropic/maxResultSizeChars".into(),
                    serde_json::json!(500_000),
                );
                tool.meta = Some(meta);
            }
            if let Some(output) = &definition.output_schema {
                let output: serde_json::Value =
                    serde_json::from_str(&ycoding_schema::stringify_json(output))
                        .map_err(io::Error::other)?;
                let output = output
                    .as_object()
                    .ok_or_else(|| io::Error::other("Tool output schema must be an object"))?
                    .clone();
                let validator = jsonschema::options()
                    .offline()
                    .build(&serde_json::Value::Object(output.clone()))
                    .map_err(io::Error::other)?;
                output_validators.insert(name.clone(), validator);
                tool.output_schema = Some(Arc::new(output));
            }
            if name.is_empty() || tools.insert(name.clone(), tool).is_some() {
                return Err(io::Error::other("Duplicate or empty tool name"));
            }
            skill_tools.push(skills::ToolEntry {
                logical_name: logical_name.unwrap_or(&name).to_owned(),
                mcp_name: name,
                description,
                input_schema: schema,
                has_output_schema: definition.output_schema.is_some(),
            });
        }
        let skills = skills::SkillCatalog::build(&skill_tools, style);
        let mut hasher = ring::digest::Context::new(&ring::digest::SHA256);
        let style_tag = match style {
            skills::ProviderStyle::Acp => 0u8,
            skills::ProviderStyle::Claude => 1u8,
        };
        hasher.update(&[style_tag]);
        for (name, tool) in &tools {
            let serialized = serde_json::to_vec(tool).map_err(io::Error::other)?;
            hasher.update(&(name.len() as u64).to_le_bytes());
            hasher.update(name.as_bytes());
            hasher.update(&(serialized.len() as u64).to_le_bytes());
            hasher.update(&serialized);
        }
        if let Some(instructions) = skills.instructions() {
            hasher.update(&(instructions.len() as u64).to_le_bytes());
            hasher.update(instructions.as_bytes());
        }
        for (uri, digest) in skills.resource_digests() {
            hasher.update(&(uri.len() as u64).to_le_bytes());
            hasher.update(uri.as_bytes());
            hasher.update(&(digest.len() as u64).to_le_bytes());
            hasher.update(digest.as_bytes());
        }
        let finished = hasher.finish();
        let mut digest = [0u8; 32];
        digest.copy_from_slice(finished.as_ref());
        Ok(Self {
            tools,
            validators,
            output_validators,
            skills,
            digest,
        })
    }
}

#[cfg(unix)]
#[derive(Clone)]
struct ServerPeer {
    outbound: async_channel::Sender<JsonRpcMessage>,
}

#[cfg(unix)]
impl ServerPeer {
    async fn send_message(&self, message: JsonRpcMessage) -> io::Result<()> {
        self.outbound
            .send(message)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "MCP peer closed"))
    }

    async fn notify_tool_list_changed(&self) -> io::Result<()> {
        self.send_message(JsonRpcMessage::notification(
            "notifications/tools/list_changed",
            None,
        ))
        .await
    }

    async fn notify_resource_list_changed(&self) -> io::Result<()> {
        self.send_message(JsonRpcMessage::notification(
            "notifications/resources/list_changed",
            None,
        ))
        .await
    }

    async fn notify_progress(&self, token: serde_json::Value, progress: f64) -> io::Result<()> {
        self.send_message(JsonRpcMessage::notification(
            "notifications/progress",
            Some(serde_json::json!({
                "progressToken": token,
                "progress": progress,
            })),
        ))
        .await
    }
}

#[cfg(unix)]
#[derive(Clone)]
struct Handler {
    catalog: Arc<RwLock<Arc<Catalog>>>,
    peers: Arc<Mutex<BTreeMap<u64, ServerPeer>>>,
    proposals: async_channel::Sender<Proposal>,
    active: Arc<Mutex<HashSet<String>>>,
    native: Arc<Mutex<NativeCalls>>,
}

#[cfg(unix)]
impl Handler {
    fn catalog(&self) -> Arc<Catalog> {
        self.catalog
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

#[cfg(unix)]
#[derive(Default)]
struct NativeCalls {
    entries: BTreeMap<String, Option<NativeCall>>,
    completed: VecDeque<(String, usize)>,
    bytes: usize,
}

#[cfg(unix)]
impl NativeCalls {
    fn settle(&mut self, id: String, bytes: Option<usize>) {
        const MAX_BYTES: usize = 8 * 1024 * 1024;
        let Some(bytes) = bytes.filter(|size| *size <= MAX_BYTES) else {
            self.entries.insert(id, None);
            return;
        };
        self.completed.push_back((id, bytes));
        self.bytes += bytes;
        while self.bytes > MAX_BYTES {
            let (oldest, size) = self.completed.pop_front().expect("retained native reply");
            self.bytes -= size;
            self.entries.insert(oldest, None);
        }
    }
}

#[cfg(unix)]
fn value_bytes(value: &serde_json::Value) -> usize {
    use serde_json::Value;
    size_of::<Value>()
        + match value {
            Value::String(text) => text.capacity(),
            Value::Array(items) => items.iter().map(value_bytes).sum(),
            Value::Object(fields) => fields
                .iter()
                .map(|(key, value)| size_of::<String>() + key.capacity() + value_bytes(value))
                .sum(),
            _ => 0,
        }
}

#[cfg(unix)]
fn reply_bytes(payload: &ToolResultPayload) -> usize {
    match payload {
        ToolResultPayload::Success {
            value,
            structured,
            media,
        } => {
            value_bytes(value)
                + structured.as_ref().map_or(0, value_bytes)
                + media
                    .iter()
                    .map(|block| block.data.capacity() + block.mime_type.capacity())
                    .sum::<usize>()
        }
        ToolResultPayload::Error(message) => message.capacity(),
    }
}

#[cfg(unix)]
struct NativeCall {
    name: String,
    arguments: serde_json::Value,
    result: watch::Receiver<Option<ToolResultPayload>>,
}

#[cfg(unix)]
struct PeerRegistration {
    id: u64,
    peers: Arc<Mutex<BTreeMap<u64, ServerPeer>>>,
}

#[cfg(unix)]
impl Drop for PeerRegistration {
    fn drop(&mut self) {
        self.peers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.id);
    }
}

#[cfg(unix)]
struct AbortOnDrop(TaskHandle<()>);

#[cfg(unix)]
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(unix)]
struct LimitedRead<R> {
    reader: R,
    line_bytes: usize,
}

#[cfg(unix)]
impl<R: AsyncRead> AsyncRead for LimitedRead<R> {
    async fn read<B: IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        let BufResult(res, buf) = self.reader.read(buf).await;
        match res {
            Ok(n) => {
                for byte in &buf.as_init()[..n] {
                    if *byte == b'\n' {
                        self.line_bytes = 0;
                    } else {
                        self.line_bytes += 1;
                    }
                    if self.line_bytes > 8 * 1024 * 1024 {
                        return BufResult(
                            Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "MCP message exceeds limit",
                            )),
                            buf,
                        );
                    }
                }
                BufResult(Ok(n), buf)
            }
            Err(error) => BufResult(Err(error), buf),
        }
    }
}

#[cfg(unix)]
struct LineReader<R> {
    reader: R,
    buf: Vec<u8>,
}

#[cfg(unix)]
impl<R: AsyncRead> LineReader<R> {
    fn new(reader: R) -> Self {
        Self {
            reader,
            buf: Vec::new(),
        }
    }

    async fn read_line(&mut self, out: &mut String) -> io::Result<usize> {
        loop {
            if let Some(end) = self.buf.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=end).collect();
                let text = String::from_utf8(line)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                let len = text.len();
                out.push_str(&text);
                return Ok(len);
            }
            let BufResult(res, chunk) = self.reader.read(Vec::with_capacity(8192)).await;
            let n = res?;
            if n == 0 {
                if self.buf.is_empty() {
                    return Ok(0);
                }
                let line = std::mem::take(&mut self.buf);
                let text = String::from_utf8(line)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                let len = text.len();
                out.push_str(&text);
                return Ok(len);
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

#[cfg(unix)]
struct Active {
    id: String,
    active: Arc<Mutex<HashSet<String>>>,
}

#[cfg(unix)]
impl Drop for Active {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.id);
    }
}

#[cfg(unix)]
fn server_implementation() -> Implementation {
    Implementation::new("ycoding", env!("CARGO_PKG_VERSION"))
}

#[cfg(unix)]
fn reject_cursor(params: Option<&serde_json::Value>) -> Result<(), ErrorData> {
    if params
        .and_then(|params| params.get("cursor"))
        .is_some_and(|cursor| !cursor.is_null())
    {
        return Err(ErrorData::invalid_params("Invalid pagination cursor", None));
    }
    Ok(())
}

#[cfg(unix)]
fn custom_result(mut payload: serde_json::Map<String, serde_json::Value>) -> serde_json::Value {
    payload.insert(
        "resultType".into(),
        serde_json::Value::String("complete".into()),
    );
    payload.insert("ttlMs".into(), serde_json::json!(0));
    payload.insert(
        "cacheScope".into(),
        serde_json::Value::String("private".into()),
    );
    serde_json::Value::Object(payload)
}

#[cfg(unix)]
fn validate_optional_cursor_params(params: Option<&serde_json::Value>) -> Result<(), ErrorData> {
    let Some(params) = params else {
        return Ok(());
    };
    let object = params
        .as_object()
        .ok_or_else(|| ErrorData::invalid_params("Request params must be an object", None))?;
    for (key, value) in object {
        if key == "_meta" {
            continue;
        }
        if key != "cursor" || !value.is_null() {
            return Err(ErrorData::invalid_params(
                "Invalid request parameters",
                None,
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn required_uri_param(
    params: Option<&serde_json::Value>,
    allow_cursor: bool,
) -> Result<&str, ErrorData> {
    let object = params
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| ErrorData::invalid_params("Request params must be an object", None))?;
    for (key, value) in object {
        match key.as_str() {
            "_meta" | "uri" => {}
            "cursor" if allow_cursor && value.is_null() => {}
            _ => {
                return Err(ErrorData::invalid_params(
                    "Invalid request parameters",
                    None,
                ));
            }
        }
    }
    object
        .get("uri")
        .and_then(serde_json::Value::as_str)
        .filter(|uri| !uri.is_empty())
        .ok_or_else(|| ErrorData::invalid_params("Missing required uri parameter", None))
}

#[cfg(unix)]
fn attach_modern_cache_fields(
    payload: &mut serde_json::Map<String, serde_json::Value>,
    modern: bool,
) {
    if modern {
        payload.insert("resultType".into(), serde_json::json!("complete"));
        payload.insert("ttlMs".into(), serde_json::json!(0));
        payload.insert("cacheScope".into(), serde_json::json!("private"));
    }
}

#[cfg(unix)]
impl Handler {
    fn capabilities_value(&self) -> serde_json::Value {
        serde_json::json!({
            "tools": { "listChanged": true },
            "resources": { "listChanged": true },
            "extensions": {
                ycoding_schema::mcp_skill::EXTENSION_ID: {
                    "directoryRead": true
                }
            }
        })
    }

    fn discover_result(&self) -> DiscoverResult {
        let mut meta = serde_json::Map::new();
        meta.insert(
            META_SERVER_INFO.into(),
            serde_json::to_value(server_implementation()).expect("serverInfo serialization"),
        );
        DiscoverResult {
            result_type: "complete".into(),
            supported_versions: KNOWN_SERVER_VERSIONS
                .iter()
                .map(|version| (*version).to_owned())
                .collect(),
            capabilities: self.capabilities_value(),
            instructions: self.catalog().skills.instructions().map(str::to_owned),
            ttl_ms: 0,
            cache_scope: CacheScope::Private,
            meta: Some(meta),
        }
    }

    fn initialize_result(&self, requested_version: &str) -> serde_json::Value {
        let negotiated = if has_initialize(requested_version)
            && KNOWN_SERVER_VERSIONS.contains(&requested_version)
        {
            requested_version
        } else {
            KNOWN_SERVER_VERSIONS
                .iter()
                .copied()
                .filter(|version| has_initialize(version))
                .max()
                .unwrap_or("2025-11-25")
        };
        let mut payload = serde_json::Map::new();
        payload.insert("protocolVersion".into(), serde_json::json!(negotiated));
        payload.insert("capabilities".into(), self.capabilities_value());
        payload.insert(
            "serverInfo".into(),
            serde_json::to_value(server_implementation()).expect("serverInfo serialization"),
        );
        if let Some(instructions) = self.catalog().skills.instructions() {
            payload.insert("instructions".into(), serde_json::json!(instructions));
        }
        serde_json::Value::Object(payload)
    }

    async fn handle_request(
        &self,
        request: JsonRpcRequest,
        ct: CancellationToken,
        peer: ServerPeer,
        negotiated_version: Option<&str>,
        request_metadata_required: bool,
    ) -> Result<serde_json::Value, ErrorData> {
        let requested_version = request.protocol_version_meta().map(str::to_owned);
        let uses_inline = request.method != "initialize";
        if uses_inline
            && let Some(version) = requested_version.as_deref()
            && !KNOWN_SERVER_VERSIONS.contains(&version)
        {
            return Err(ErrorData::unsupported_protocol_version(
                version,
                &KNOWN_SERVER_VERSIONS,
            ));
        }
        let requires_meta = uses_inline
            && (request.method == "server/discover"
                || request_metadata_required
                || requested_version.as_deref().is_some_and(is_modern));
        if requires_meta {
            let missing = missing_required_request_meta(request.meta());
            if !missing.is_empty() {
                return Err(ErrorData::invalid_params(
                    format!(
                        "request _meta is missing or has malformed required fields: {}",
                        missing.join(", ")
                    ),
                    None,
                ));
            }
        }
        let effective_version = requested_version.as_deref().or(negotiated_version);
        let modern = effective_version.is_some_and(is_modern);
        let result = match request.method.as_str() {
            "ping" => {
                if modern {
                    Err(ErrorData::new(ErrorCode::METHOD_NOT_FOUND, "ping", None))
                } else {
                    Ok(serde_json::json!({}))
                }
            }
            "server/discover" => serde_json::to_value(self.discover_result()).map_err(|_| {
                ErrorData::internal_error("Failed to serialize discover result", None)
            }),
            "tools/list" => {
                reject_cursor(request.params.as_ref())?;
                let catalog = self.catalog();
                let tools = catalog.tools.values().cloned().collect::<Vec<_>>();
                let mut payload = serde_json::Map::new();
                payload.insert(
                    "tools".into(),
                    serde_json::to_value(tools).map_err(|_| {
                        ErrorData::internal_error("Failed to serialize tools", None)
                    })?,
                );
                attach_modern_cache_fields(&mut payload, modern);
                Ok(serde_json::Value::Object(payload))
            }
            "resources/list" => {
                reject_cursor(request.params.as_ref())?;
                let catalog = self.catalog();
                let resources = catalog.skills.list_resources();
                let mut payload = serde_json::Map::new();
                payload.insert(
                    "resources".into(),
                    serde_json::to_value(resources).map_err(|_| {
                        ErrorData::internal_error("Failed to serialize resources", None)
                    })?,
                );
                attach_modern_cache_fields(&mut payload, modern);
                Ok(serde_json::Value::Object(payload))
            }
            "resources/templates/list" => {
                reject_cursor(request.params.as_ref())?;
                let mut payload = serde_json::Map::new();
                payload.insert("resourceTemplates".into(), serde_json::json!([]));
                attach_modern_cache_fields(&mut payload, modern);
                Ok(serde_json::Value::Object(payload))
            }
            "resources/read" => {
                let uri = request
                    .params
                    .as_ref()
                    .and_then(|params| params.get("uri"))
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        ErrorData::invalid_params("Missing required uri parameter", None)
                    })?;
                let catalog = self.catalog();
                if let Some(file) = catalog.skills.read_resource(uri) {
                    let mut payload = serde_json::Map::new();
                    payload.insert(
                        "contents".into(),
                        serde_json::json!([{
                            "uri": file.uri,
                            "mimeType": file.mime_type,
                            "text": file.content,
                        }]),
                    );
                    attach_modern_cache_fields(&mut payload, modern);
                    Ok(serde_json::Value::Object(payload))
                } else {
                    Err(ErrorData::resource_not_found(
                        "Unknown resource",
                        Some(serde_json::json!({ "uri": uri })),
                    ))
                }
            }
            ycoding_schema::mcp_skill::LIST_METHOD => {
                validate_optional_cursor_params(request.params.as_ref())?;
                let catalog = self.catalog();
                let mut payload = serde_json::Map::new();
                payload.insert(
                    "skills".into(),
                    serde_json::Value::Array(catalog.skills.list_skills()),
                );
                Ok(custom_result(payload))
            }
            ycoding_schema::mcp_skill::GET_METHOD => {
                let uri = required_uri_param(request.params.as_ref(), false)?;
                let catalog = self.catalog();
                let skill = catalog.skills.get_skill(uri).ok_or_else(|| {
                    ErrorData::invalid_params(
                        "Unknown skill",
                        Some(serde_json::json!({ "uri": uri })),
                    )
                })?;
                let mut payload = serde_json::Map::new();
                payload.insert("skill".into(), skill);
                Ok(custom_result(payload))
            }
            ycoding_schema::mcp_skill::DIRECTORY_READ_METHOD => {
                let uri = required_uri_param(request.params.as_ref(), true)?;
                let catalog = self.catalog();
                let resources = catalog.skills.read_directory(uri).ok_or_else(|| {
                    ErrorData::invalid_params(
                        "Unknown resource directory",
                        Some(serde_json::json!({ "uri": uri })),
                    )
                })?;
                let mut payload = serde_json::Map::new();
                payload.insert("resources".into(), serde_json::Value::Array(resources));
                Ok(custom_result(payload))
            }
            "tools/call" => {
                let mut call_result = self.handle_call_tool(&request, ct, peer).await?;
                if !modern {
                    call_result.result_type = None;
                }
                serde_json::to_value(call_result).map_err(|_| {
                    ErrorData::internal_error("Failed to serialize tool call result", None)
                })
            }
            _ => Err(ErrorData::new(
                ErrorCode::METHOD_NOT_FOUND,
                request.method,
                None,
            )),
        };
        result.map_err(|mut error| {
            if modern && error.code == ErrorCode::RESOURCE_NOT_FOUND {
                error.code = ErrorCode::INVALID_PARAMS;
            }
            error
        })
    }

    async fn handle_call_tool(
        &self,
        request: &JsonRpcRequest,
        ct: CancellationToken,
        peer: ServerPeer,
    ) -> Result<CallToolResult, ErrorData> {
        let params = request
            .params
            .as_ref()
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| ErrorData::invalid_params("Request params must be an object", None))?;
        let name = params
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ErrorData::invalid_params("Missing tool name", None))?
            .to_owned();
        let catalog = self.catalog();
        if !catalog.tools.contains_key(&name) {
            return Err(ErrorData::invalid_params("Unknown tool", None));
        }
        let arguments = match params.get("arguments") {
            None | Some(serde_json::Value::Null) => {
                serde_json::Value::Object(serde_json::Map::new())
            }
            Some(value @ serde_json::Value::Object(_)) => value.clone(),
            Some(_) => {
                return Err(ErrorData::invalid_params(
                    "Tool arguments must be an object",
                    None,
                ));
            }
        };
        if !catalog.validators[&name].is_valid(&arguments) {
            return Err(ErrorData::invalid_params(
                "Tool arguments do not match the schema",
                None,
            ));
        }
        let meta = request.meta();
        let native_tool_use_id = match meta.and_then(|meta| meta.get("claudecode/toolUseId")) {
            None => None,
            Some(serde_json::Value::String(id))
                if !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control) =>
            {
                Some(id.clone())
            }
            Some(_) => {
                return Err(ErrorData::invalid_params(
                    "Invalid native tool use ID",
                    None,
                ));
            }
        };
        let id = serde_json::to_string(&request.id)
            .map_err(|_| ErrorData::internal_error("Invalid request ID", None))?;
        {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if active.len() >= 64 || !active.insert(id.clone()) {
                return Err(ErrorData::invalid_params(
                    "Duplicate or excessive concurrent request",
                    None,
                ));
            }
        }
        let _active = Active {
            id: id.clone(),
            active: self.active.clone(),
        };
        let mut result = {
            let mut native = self
                .native
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let existing = native_tool_use_id
                .as_ref()
                .and_then(|id| native.entries.get(id));
            if let Some(existing) = existing {
                let Some(existing) = existing else {
                    return Err(ErrorData::internal_error(
                        "Native tool reply no longer retained; call was not repeated",
                        None,
                    ));
                };
                if existing.name != name || existing.arguments != arguments {
                    return Err(ErrorData::invalid_params(
                        "Conflicting native tool use ID",
                        None,
                    ));
                }
                existing.result.clone()
            } else {
                if native_tool_use_id.is_some() && native.entries.len() >= 4096 {
                    return Err(ErrorData::internal_error(
                        "Native tool use ID limit reached",
                        None,
                    ));
                }
                let (reply, incoming) = oneshot::channel();
                let cancellation = ct.clone();
                self.proposals
                    .try_send(Proposal {
                        id,
                        native_tool_use_id: native_tool_use_id.clone(),
                        name: name.clone(),
                        arguments: arguments.clone(),
                        cancelled: cancellation.clone(),
                        reply,
                    })
                    .map_err(|_| ErrorData::internal_error("Tool dispatcher unavailable", None))?;
                let (outgoing, result) = watch::channel(None);
                let dispatcher = self.proposals.clone();
                let replay = native_tool_use_id.map(|native_id| {
                    let size = name.capacity() + value_bytes(&arguments);
                    native.entries.insert(
                        native_id.clone(),
                        Some(NativeCall {
                            name: name.clone(),
                            arguments,
                            result: result.clone(),
                        }),
                    );
                    (self.native.clone(), native_id, size)
                });
                spawn(async move {
                    let mut incoming_fut = std::pin::pin!(incoming.fuse());
                    let mut closed_fut = std::pin::pin!(dispatcher.closed().fuse());
                    let reply = futures_util::select_biased! {
                        value = incoming_fut => value.ok(),
                        _ = closed_fut => {
                            cancellation.cancel();
                            None
                        },
                    };
                    if let Some((native, id, size)) = replay {
                        let bytes = reply.as_ref().map(|payload| size + reply_bytes(payload));
                        native
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .settle(id, bytes);
                    }
                    if let Some(value) = reply {
                        let _ = outgoing.send_replace(Some(value));
                    }
                })
                .detach();
                result
            }
        };
        let _keepalive = meta
            .and_then(|meta| meta.get("progressToken"))
            .cloned()
            .map(|token| {
                let peer = peer.clone();
                let cancelled = ct.clone();
                AbortOnDrop(spawn(async move {
                    let mut interval = interval(Duration::from_secs(15));
                    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    interval.tick().await;
                    let mut step = 0.0_f64;
                    loop {
                        let ticked = {
                            let mut cancel_fut = std::pin::pin!(cancelled.cancelled().fuse());
                            let mut tick_fut = std::pin::pin!(interval.tick().fuse());
                            futures_util::select! {
                                _ = cancel_fut => false,
                                _ = tick_fut => true,
                            }
                        };
                        if !ticked {
                            break;
                        }
                        step += 1.0;
                        if peer.notify_progress(token.clone(), step).await.is_err() {
                            break;
                        }
                    }
                }))
            });
        let changed = {
            let mut cancel_fut = std::pin::pin!(ct.cancelled().fuse());
            let mut result_fut = std::pin::pin!(
                async {
                    loop {
                        if let Some(value) = result.borrow_and_update().clone() {
                            return Some(value);
                        }
                        if result.changed().await.is_err() {
                            return result.borrow_and_update().clone();
                        }
                    }
                }
                .fuse()
            );
            futures_util::select! {
                _ = cancel_fut => return Err(ErrorData::internal_error("Tool call cancelled", None)),
                changed = result_fut => changed,
            }
        };
        match changed {
            Some(ToolResultPayload::Success {
                value,
                structured,
                media,
            }) => {
                let mut content: Vec<ContentBlock> = media
                    .into_iter()
                    .map(|block| ContentBlock::image(block.data, block.mime_type))
                    .collect();
                let human_text = value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string());
                if let Some(validator) = catalog.output_validators.get(&name) {
                    let candidate = structured.or_else(|| value.is_object().then(|| value.clone()));
                    let Some(structured_value) = candidate
                        .filter(|candidate| candidate.is_object() && validator.is_valid(candidate))
                    else {
                        return Ok(CallToolResult::error(vec![ContentBlock::text(
                            "Tool result does not match its output schema",
                        )]));
                    };
                    let text = if !human_text.is_empty() && !value.is_object() {
                        human_text
                    } else {
                        structured_value.to_string()
                    };
                    content.insert(0, ContentBlock::text(text));
                    let mut response = CallToolResult::success(content);
                    response.structured_content = Some(structured_value);
                    Ok(response)
                } else {
                    if !human_text.is_empty() || content.is_empty() {
                        content.insert(0, ContentBlock::text(human_text));
                    }
                    Ok(CallToolResult::success(content))
                }
            }
            Some(ToolResultPayload::Error(message)) => {
                Ok(CallToolResult::error(vec![ContentBlock::text(message)]))
            }
            None => Err(ErrorData::internal_error("Tool call cancelled", None)),
        }
    }
}

#[cfg(unix)]
async fn read_server_message(
    reader: &mut LineReader<LimitedRead<UnixStream>>,
) -> Option<JsonRpcMessage> {
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => return None,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(message) = serde_json::from_str::<JsonRpcMessage>(trimmed) {
                    return Some(message);
                }
            }
        }
    }
}

#[cfg(unix)]
async fn serve_connection(
    handler: Handler,
    read: LimitedRead<UnixStream>,
    mut write: UnixStream,
    peer_id: u64,
) {
    let (outbound_tx, outbound_rx) = async_channel::bounded::<JsonRpcMessage>(256);
    let peer = ServerPeer {
        outbound: outbound_tx.clone(),
    };
    let writer_task = spawn_local(async move {
        while let Ok(message) = outbound_rx.recv().await {
            let Ok(mut bytes) = serde_json::to_vec(&message) else {
                continue;
            };
            bytes.push(b'\n');
            if write.write_all(bytes).await.0.is_err() || write.flush().await.is_err() {
                break;
            }
        }
        let _ = write.shutdown().await;
    });

    let mut reader = LineReader::new(read);
    let mut negotiated_version: Option<String> = None;
    let mut request_metadata_required = false;
    let mut first_request: Option<JsonRpcRequest> = None;

    loop {
        let Some(message) = read_server_message(&mut reader).await else {
            drop(peer);
            drop(outbound_tx);
            let _ = writer_task.await;
            return;
        };
        match message {
            JsonRpcMessage::Request(req) if req.method == "ping" => {
                if peer
                    .send_message(JsonRpcMessage::response(req.id, serde_json::json!({})))
                    .await
                    .is_err()
                {
                    outbound_tx.close();
                    drop(peer);
                    drop(outbound_tx);
                    let _ = writer_task.await;
                    return;
                }
            }
            JsonRpcMessage::Request(req) if req.method == "initialize" => {
                let requested = req
                    .params
                    .as_ref()
                    .and_then(|params| params.get("protocolVersion"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let result = handler.initialize_result(requested);
                negotiated_version = result
                    .get("protocolVersion")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                if peer
                    .send_message(JsonRpcMessage::response(req.id, result))
                    .await
                    .is_err()
                {
                    outbound_tx.close();
                    drop(peer);
                    drop(outbound_tx);
                    let _ = writer_task.await;
                    return;
                }
                break;
            }
            JsonRpcMessage::Request(req) => {
                let missing = missing_required_request_meta(req.meta());
                let requested = match req.protocol_version_meta() {
                    Some(version) if missing.is_empty() => version.to_owned(),
                    _ => {
                        let _ = peer
                            .send_message(JsonRpcMessage::error(
                                ErrorData::invalid_params(
                                    format!(
                                        "request _meta is missing or has malformed required fields: {}",
                                        missing.join(", ")
                                    ),
                                    None,
                                ),
                                Some(req.id),
                            ))
                            .await;
                        continue;
                    }
                };
                if req.method == "server/discover" {
                    let reply = if !KNOWN_SERVER_VERSIONS.contains(&requested.as_str()) {
                        JsonRpcMessage::error(
                            ErrorData::unsupported_protocol_version(
                                &requested,
                                &KNOWN_SERVER_VERSIONS,
                            ),
                            Some(req.id),
                        )
                    } else {
                        match serde_json::to_value(handler.discover_result()) {
                            Ok(value) => JsonRpcMessage::response(req.id, value),
                            Err(_) => JsonRpcMessage::error(
                                ErrorData::internal_error(
                                    "Failed to serialize discover result",
                                    None,
                                ),
                                Some(req.id),
                            ),
                        }
                    };
                    if peer.send_message(reply).await.is_err() {
                        outbound_tx.close();
                        drop(peer);
                        drop(outbound_tx);
                        let _ = writer_task.await;
                        return;
                    }
                    continue;
                }
                if !KNOWN_SERVER_VERSIONS.contains(&requested.as_str()) {
                    let _ = peer
                        .send_message(JsonRpcMessage::error(
                            ErrorData::unsupported_protocol_version(
                                &requested,
                                &KNOWN_SERVER_VERSIONS,
                            ),
                            Some(req.id),
                        ))
                        .await;
                    continue;
                }
                request_metadata_required = true;
                first_request = Some(req);
                break;
            }
            _ => {
                drop(peer);
                drop(outbound_tx);
                let _ = writer_task.await;
                return;
            }
        }
    }

    handler
        .peers
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(peer_id, peer.clone());
    let _registration = PeerRegistration {
        id: peer_id,
        peers: handler.peers.clone(),
    };

    let in_flight: Arc<Mutex<HashMap<RequestId, CancellationToken>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let mut tasks = JoinSet::new();

    let spawn_request =
        |req: JsonRpcRequest,
         tasks: &mut JoinSet<()>,
         in_flight: &Arc<Mutex<HashMap<RequestId, CancellationToken>>>| {
            let id = req.id.clone();
            let ct = CancellationToken::new();
            in_flight
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(id.clone(), ct.clone());
            let handler = handler.clone();
            let peer = peer.clone();
            let negotiated = negotiated_version.clone();
            let in_flight = in_flight.clone();
            tasks.spawn(async move {
                let reply = match handler
                    .handle_request(
                        req,
                        ct,
                        peer.clone(),
                        negotiated.as_deref(),
                        request_metadata_required,
                    )
                    .await
                {
                    Ok(result) => JsonRpcMessage::response(id.clone(), result),
                    Err(error) => JsonRpcMessage::error(error, Some(id.clone())),
                };
                in_flight
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&id);
                let _ = peer.send_message(reply).await;
            });
        };

    if let Some(req) = first_request.take() {
        spawn_request(req, &mut tasks, &in_flight);
    }

    let (incoming_tx, incoming_rx) = async_channel::bounded::<JsonRpcMessage>(64);
    let _reader_task = spawn_local(async move {
        while let Some(message) = read_server_message(&mut reader).await {
            if incoming_tx.send(message).await.is_err() {
                break;
            }
        }
    });

    enum ConnEvent {
        Message(Option<JsonRpcMessage>),
        TaskDone,
    }

    loop {
        let event = {
            let mut msg_fut = std::pin::pin!(incoming_rx.recv().fuse());
            let mut task_fut = std::pin::pin!(
                async {
                    if tasks.is_empty() {
                        std::future::pending().await
                    } else {
                        tasks.join_next().await
                    }
                }
                .fuse()
            );
            futures_util::select! {
                message = msg_fut => ConnEvent::Message(message.ok()),
                _ = task_fut => ConnEvent::TaskDone,
            }
        };
        match event {
            ConnEvent::TaskDone => {}
            ConnEvent::Message(message) => {
                let Some(message) = message else {
                    break;
                };
                match message {
                    JsonRpcMessage::Request(req) => spawn_request(req, &mut tasks, &in_flight),
                    JsonRpcMessage::Notification(notif)
                        if notif.method == "notifications/cancelled" =>
                    {
                        if let Some(cancelled_id) = notif
                            .params
                            .as_ref()
                            .and_then(|params| params.get("requestId"))
                            .and_then(|value| {
                                serde_json::from_value::<RequestId>(value.clone()).ok()
                            })
                        {
                            let token = {
                                let mut map =
                                    in_flight.lock().unwrap_or_else(|error| error.into_inner());
                                map.remove(&cancelled_id).or_else(|| {
                                    cancelled_id
                                        .numeric_string_value()
                                        .and_then(|n| map.remove(&RequestId::Number(n)))
                                })
                            };
                            if let Some(token) = token {
                                token.cancel();
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    for (_, token) in in_flight
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .drain()
    {
        token.cancel();
    }
    tasks.abort_all();
    drop(_registration);
    outbound_tx.close();
    drop(peer);
    drop(outbound_tx);
    let _ = writer_task.await;
}

impl Bridge {
    #[cfg(unix)]
    pub async fn open(definitions: &[ToolDefinition], runtime: &Path) -> io::Result<Self> {
        let named = definitions
            .iter()
            .map(|definition| (None, definition))
            .collect::<Vec<_>>();
        Self::open_with_options(&named, runtime, skills::ProviderStyle::Acp).await
    }

    #[cfg(unix)]
    pub async fn open_for_claude(
        definitions: &[ToolDefinition],
        runtime: &Path,
    ) -> io::Result<Self> {
        let named = definitions
            .iter()
            .map(|definition| (None, definition))
            .collect::<Vec<_>>();
        Self::open_with_options(&named, runtime, skills::ProviderStyle::Claude).await
    }

    #[cfg(unix)]
    pub async fn open_for_claude_with_names(
        definitions: &[(String, ToolDefinition)],
        runtime: &Path,
    ) -> io::Result<Self> {
        Self::open_with_names(definitions, runtime, true).await
    }

    #[cfg(unix)]
    pub async fn open_with_names(
        definitions: &[(String, ToolDefinition)],
        runtime: &Path,
        claude_hints: bool,
    ) -> io::Result<Self> {
        let named = definitions
            .iter()
            .map(|(logical_name, definition)| (Some(logical_name.as_str()), definition))
            .collect::<Vec<_>>();
        let style = if claude_hints {
            skills::ProviderStyle::Claude
        } else {
            skills::ProviderStyle::Acp
        };
        Self::open_with_options(&named, runtime, style).await
    }

    #[cfg(unix)]
    pub async fn update_tools(&self, definitions: &[(String, ToolDefinition)]) -> io::Result<bool> {
        let named = definitions
            .iter()
            .map(|(logical_name, definition)| (Some(logical_name.as_str()), definition))
            .collect::<Vec<_>>();
        let next = Arc::new(Catalog::build(&named, self.style)?);
        {
            let mut guard = self
                .catalog
                .write()
                .unwrap_or_else(|error| error.into_inner());
            if guard.digest == next.digest && guard.tools == next.tools {
                return Ok(false);
            }
            *guard = next;
        }
        let peers: Vec<ServerPeer> = self
            .peers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .cloned()
            .collect();
        for peer in peers {
            let _ = peer.notify_tool_list_changed().await;
            let _ = peer.notify_resource_list_changed().await;
        }
        Ok(true)
    }

    #[cfg(unix)]
    async fn open_with_options(
        definitions: &[(Option<&str>, &ToolDefinition)],
        runtime: &Path,
        style: skills::ProviderStyle,
    ) -> io::Result<Self> {
        let catalog = Arc::new(RwLock::new(Arc::new(Catalog::build(definitions, style)?)));
        let random = crate::platform::random::<32>()?;
        let capability = random
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let directory_id = crate::platform::random::<8>()?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let base_dir = {
            let candidate = std::env::temp_dir();
            // macOS limits sockaddr_un.sun_path to 104 bytes; fall back to /tmp
            // when a deeply nested TMPDIR would exceed that socket path budget.
            if candidate
                .join(format!("yc-mcp-{directory_id}"))
                .join("bridge.sock")
                .as_os_str()
                .len()
                >= 96
            {
                PathBuf::from("/tmp")
            } else {
                candidate
            }
        };
        let directory = base_dir.join(format!("yc-mcp-{directory_id}"));
        let socket = directory.join("bridge.sock");
        let std_listener = {
            let directory = directory.clone();
            let socket = socket.clone();
            crate::exec::spawn_blocking(move || {
                std::fs::DirBuilder::new().mode(0o700).create(&directory)?;
                std::os::unix::net::UnixListener::bind(&socket).inspect_err(|_| {
                    let _ = std::fs::remove_dir(&directory);
                })
            })
            .await
            .map_err(io::Error::other)??
        };
        let (sender, proposals) = async_channel::bounded(64);
        let peers = Arc::new(Mutex::new(BTreeMap::new()));
        let handler = Handler {
            catalog: catalog.clone(),
            peers: peers.clone(),
            proposals: sender,
            active: Arc::new(Mutex::new(HashSet::new())),
            native: Default::default(),
        };
        let secret = capability.clone();
        let task = spawn(async move {
            let _ = spawn_local(async move {
                let Ok(listener) = UnixListener::from_std(std_listener) else {
                    return;
                };
                // A provider may hold several relays open at once (a restarted MCP client
                // or concurrent provider subagents), so no connection's handshake or
                // service may delay accepting the next one. The connections live inside
                // this task, so aborting the bridge task ends all of them.
                let mut connections = futures_util::stream::FuturesUnordered::new();
                let mut accept = std::pin::pin!(listener.accept().fuse());
                let mut next_peer_id = 0u64;
                loop {
                    let accepted = futures_util::select_biased! {
                        accepted = accept.as_mut() => accepted,
                        () = futures_util::StreamExt::select_next_some(&mut connections) => continue,
                    };
                    accept.set(listener.accept().fuse());
                    let Ok((mut stream, _)) = accepted else {
                        break;
                    };
                    let peer_id = next_peer_id;
                    next_peer_id = next_peer_id.wrapping_add(1);
                    let handler = handler.clone();
                    let secret = secret.clone();
                    connections.push(async move {
                        let Ok(BufResult(Ok(()), supplied)) =
                            timeout(Duration::from_secs(5), stream.read_exact([0u8; 64])).await
                        else {
                            return;
                        };
                        if supplied
                            .iter()
                            .zip(secret.as_bytes())
                            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
                            != 0
                        {
                            return;
                        }
                        let (read, write) = stream.into_split();
                        let read = LimitedRead {
                            reader: read,
                            line_bytes: 0,
                        };
                        serve_connection(handler, read, write, peer_id).await;
                    });
                }
            })
            .await;
        });
        Ok(Self {
            relay: Relay {
                command: runtime.to_owned(),
                args: vec!["--ycoding-internal-provider-mcp-v1".into()],
                env: vec![
                    (
                        "YCODING_PROVIDER_MCP_SOCKET".into(),
                        socket.to_string_lossy().into_owned(),
                    ),
                    ("YCODING_PROVIDER_MCP_CAPABILITY".into(), capability),
                ],
            },
            proposals,
            catalog,
            peers,
            style,
            task,
            directory,
        })
    }

    #[cfg(not(unix))]
    pub async fn open(_: &[ToolDefinition], _: &Path) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The provider MCP relay requires Unix sockets",
        ))
    }

    #[cfg(not(unix))]
    pub async fn open_for_claude(
        definitions: &[ToolDefinition],
        runtime: &Path,
    ) -> io::Result<Self> {
        Self::open(definitions, runtime).await
    }

    #[cfg(not(unix))]
    pub async fn open_for_claude_with_names(
        _: &[(String, ToolDefinition)],
        runtime: &Path,
    ) -> io::Result<Self> {
        Self::open(&[], runtime).await
    }

    #[cfg(not(unix))]
    pub async fn open_with_names(
        _: &[(String, ToolDefinition)],
        runtime: &Path,
        _: bool,
    ) -> io::Result<Self> {
        Self::open(&[], runtime).await
    }

    #[cfg(not(unix))]
    pub async fn update_tools(&self, _: &[(String, ToolDefinition)]) -> io::Result<bool> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The provider MCP relay requires Unix sockets",
        ))
    }

    pub fn relay(&self) -> &Relay {
        &self.relay
    }
    pub async fn next(&mut self) -> Option<Proposal> {
        while let Ok(proposal) = self.proposals.recv().await {
            if !proposal.cancelled.is_cancelled() {
                return Some(proposal);
            }
        }
        None
    }
}

#[cfg(unix)]
impl Drop for Bridge {
    fn drop(&mut self) {
        self.task.abort();
        let directory = std::mem::take(&mut self.directory);
        let cleanup = move || {
            let _ = std::fs::remove_file(directory.join("bridge.sock"));
            let _ = std::fs::remove_dir(&directory);
        };
        if compio::runtime::Runtime::try_current().is_some() {
            crate::exec::spawn_blocking(cleanup).detach();
        } else {
            cleanup();
        }
    }
}

#[cfg(all(test, not(unix)))]
#[compio::test]
async fn provider_relay_requires_unix_sockets() {
    assert!(matches!(
        Bridge::open(&[], Path::new("ycoding-runtime")).await,
        Err(error) if error.kind() == io::ErrorKind::Unsupported
    ));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::resources::downstream::{
        ANTIGRAVITY_DOWNSTREAM_CONTRACT, DOWNSTREAM_CONTRACT, MediaBlock,
    };
    use ycoding_ai::llm::ToolDefinition;
    use ycoding_schema::parse_json;

    fn tool(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: "Synthetic test tool".into(),
            input_schema: parse_json(r#"{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]}"#).unwrap(),
            output_schema: Some(parse_json(r#"{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]}"#).unwrap()),
            cache: None,
            metadata: None,
            native: None,
        }
    }

    #[compio::test]
    async fn bridge_rejects_duplicate_declarations() {
        assert!(
            Bridge::open(
                &[tool("read"), tool("read")],
                std::path::Path::new("/synthetic/runtime")
            )
            .await
            .is_err()
        );
    }

    #[compio::test]
    async fn bridge_rejects_oversized_messages() {
        let bytes = vec![b'x'; 8 * 1024 * 1024 + 1];
        let mut input = LimitedRead {
            reader: bytes.as_slice(),
            line_bytes: 0,
        };
        assert_eq!(
            input.read_to_end(Vec::new()).await.0.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[compio::test]
    async fn relay_reconnects_to_the_same_bridge_after_stdio_eof() {
        let bridge = Bridge::open(&[tool("read")], Path::new("/synthetic/runtime"))
            .await
            .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        for _ in 0..2 {
            let mut stream = UnixStream::connect(socket).await.unwrap();
            stream
                .write_all(capability.as_bytes().to_vec())
                .await
                .0
                .unwrap();
            let (read, mut write) = stream.into_split();
            let mut read = LineReader::new(read);
            write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n".as_slice()).await.0.unwrap();
            let mut line = String::new();
            assert_ne!(
                read.read_line(&mut line).await.unwrap(),
                0,
                "relay exited before MCP initialization"
            );
            assert!(
                serde_json::from_str::<serde_json::Value>(&line)
                    .unwrap()
                    .get("result")
                    .is_some()
            );
            write.shutdown().await.unwrap();
            line.clear();
            assert_eq!(read.read_line(&mut line).await.unwrap(), 0);
        }
    }

    #[compio::test]
    async fn bridge_serves_concurrent_relays_while_an_earlier_relay_stays_open() {
        let bridge = Bridge::open(&[tool("read")], Path::new("/synthetic/runtime"))
            .await
            .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let _unauthenticated = UnixStream::connect(socket).await.unwrap();
        let mut open = Vec::new();
        for relay in 0..3 {
            let mut stream = UnixStream::connect(socket).await.unwrap();
            stream
                .write_all(capability.as_bytes().to_vec())
                .await
                .0
                .unwrap();
            let (read, mut write) = stream.into_split();
            let mut read = LineReader::new(read);
            write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n".as_slice()).await.0.unwrap();
            let mut line = String::new();
            let answered = timeout(Duration::from_secs(2), read.read_line(&mut line))
                .await
                .unwrap_or_else(|_| {
                    panic!("relay {relay} was not served while earlier relays stayed open")
                })
                .unwrap();
            assert_ne!(answered, 0, "relay {relay} closed before initialization");
            assert!(
                serde_json::from_str::<serde_json::Value>(&line)
                    .unwrap()
                    .get("result")
                    .is_some()
            );
            open.push((read, write));
        }
    }

    #[compio::test]
    async fn bridge_evicted_result_never_redispatches() {
        let mut bridge = Bridge::open(&[tool("read")], Path::new("/synthetic/runtime"))
            .await
            .unwrap();
        let mut stream = UnixStream::connect(&bridge.relay.env[0].1).await.unwrap();
        stream
            .write_all(bridge.relay.env[1].1.as_bytes().to_vec())
            .await
            .0
            .unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = LineReader::new(read);
        let request = |id: usize, call: &str| {
            let mut meta = modern_meta();
            meta["claudecode/toolUseId"] = serde_json::json!(call);
            serde_json::json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"read","arguments":{"value":"test"},"_meta":meta}})
        };
        for (id, call) in ["first", "second"].into_iter().enumerate() {
            let run = async {
                let proposal = bridge.next().await.unwrap();
                proposal
                    .reply
                    .send(ToolResultPayload::Success {
                        value: serde_json::json!({"data":"x".repeat(5 * 1024 * 1024)}),
                        structured: Some(serde_json::json!({"ok":true})),
                        media: vec![],
                    })
                    .unwrap();
            };
            let (response, ()) =
                futures_util::join!(rpc(&mut read, &mut write, request(id, call)), run);
            assert_eq!(response["result"]["structuredContent"]["ok"], true);
        }
        let recent = rpc(&mut read, &mut write, request(3, "second")).await;
        assert_eq!(recent["result"]["structuredContent"]["ok"], true);
        let old = timeout(
            Duration::from_secs(2),
            rpc(&mut read, &mut write, request(4, "first")),
        )
        .await
        .unwrap();
        assert!(
            old.get("error").is_some(),
            "evicted reply must be unavailable"
        );
        assert!(bridge.proposals.try_recv().is_err());
    }

    #[compio::test]
    async fn bridge_authenticates_lists_and_correlates_calls() {
        let mut plain = tool("plain");
        plain.output_schema = None;
        let mut bridge = Bridge::open(&[tool("read"), plain], Path::new("/synthetic/runtime"))
            .await
            .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut rejected = UnixStream::connect(socket).await.unwrap();
        rejected.write_all([b'0'; 64]).await.0.unwrap();
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream
            .write_all(capability.as_bytes().to_vec())
            .await
            .0
            .unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = LineReader::new(read);
        let mut line = String::new();
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n".as_slice()).await.0.unwrap();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 1);
        assert!(response.get("result").is_some());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n".as_slice()).await.0.unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert!(
            response["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "read")
        );
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"synthetic\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_test\"}}}\n".as_slice()).await.0.unwrap();
        let proposal = bridge.next().await.unwrap();
        assert_eq!(proposal.name, "read");
        assert_eq!(proposal.native_tool_use_id.as_deref(), Some("toolu_test"));
        assert_eq!(proposal.arguments["value"], "synthetic");
        proposal
            .reply
            .send(ToolResultPayload::value(serde_json::json!({"ok":true})))
            .unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 3);
        assert_eq!(
            response["result"]["structuredContent"],
            serde_json::json!({"ok": true})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                response["result"]["content"][0]["text"].as_str().unwrap()
            )
            .unwrap(),
            serde_json::json!({"ok": true})
        );
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"synthetic\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_test\"}}}\n{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"different\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_test\"}}}\n".as_slice()).await.0.unwrap();
        for _ in 0..2 {
            line.clear();
            read.read_line(&mut line).await.unwrap();
            let response: serde_json::Value = serde_json::from_str(&line).unwrap();
            match response["id"].as_i64().unwrap() {
                4 => assert_eq!(
                    response["result"]["structuredContent"],
                    serde_json::json!({"ok": true})
                ),
                5 => assert!(response.get("error").is_some()),
                _ => panic!("unexpected response"),
            }
        }
        assert!(bridge.proposals.try_recv().is_err());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/call\",\"params\":{\"name\":\"plain\",\"arguments\":{\"value\":\"plain\"}}}\n".as_slice()).await.0.unwrap();
        bridge
            .next()
            .await
            .unwrap()
            .reply
            .send(ToolResultPayload::text("plain result"))
            .unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["result"]["content"][0]["text"], "plain result");
        assert!(response["result"].get("structuredContent").is_none());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{}}}\n{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"tools/call\",\"params\":{\"name\":\"unknown\",\"arguments\":{}}}\n".as_slice()).await.0.unwrap();
        for _ in 0..2 {
            line.clear();
            read.read_line(&mut line).await.unwrap();
            let response: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert!(matches!(response["id"].as_i64(), Some(7 | 8)));
            assert!(response.get("error").is_some());
        }
        assert!(bridge.proposals.try_recv().is_err());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"bad-output\"}}}\n".as_slice()).await.0.unwrap();
        let invalid = bridge.next().await.unwrap();
        invalid
            .reply
            .send(ToolResultPayload::text("not an object"))
            .unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 9);
        assert_eq!(response["result"]["isError"], true);
        assert!(response["result"].get("structuredContent").is_none());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"pending\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_cancelled\"}}}\n".as_slice()).await.0.unwrap();
        let pending = bridge.next().await.unwrap();
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":6,\"reason\":\"test\"}}\n".as_slice()).await.0.unwrap();
        timeout(Duration::from_secs(2), pending.cancelled.cancelled())
            .await
            .unwrap();
        pending
            .reply
            .send(ToolResultPayload::value(serde_json::json!({"ok": true})))
            .unwrap();
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"pending\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_cancelled\"}}}\n".as_slice()).await.0.unwrap();
        loop {
            line.clear();
            read.read_line(&mut line).await.unwrap();
            let response: serde_json::Value = serde_json::from_str(&line).unwrap();
            if response["id"] == 11 {
                assert_eq!(
                    response["result"]["structuredContent"],
                    serde_json::json!({"ok": true})
                );
                break;
            }
            assert_eq!(response["id"], 6);
        }
        assert!(bridge.proposals.try_recv().is_err());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":12,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"shutdown\"}}}\n".as_slice()).await.0.unwrap();
        let mut pending = bridge.next().await.unwrap();
        drop(bridge);
        timeout(Duration::from_secs(2), pending.reply.cancellation())
            .await
            .unwrap();
    }

    fn modern_meta() -> serde_json::Value {
        serde_json::json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
            "io.modelcontextprotocol/clientInfo": {"name": "test-acp", "version": "1"}
        })
    }

    async fn rpc(
        read: &mut LineReader<UnixStream>,
        write: &mut UnixStream,
        request: serde_json::Value,
    ) -> serde_json::Value {
        write
            .write_all(format!("{request}\n").into_bytes())
            .await
            .0
            .unwrap();
        let mut line = String::new();
        assert_ne!(read.read_line(&mut line).await.unwrap(), 0);
        serde_json::from_str(&line).unwrap()
    }

    #[compio::test]
    async fn bridge_supports_mcp_2026_07_28_discover_and_stateless_lifecycle() {
        let mut no_args = tool("status");
        no_args.input_schema =
            parse_json(r#"{"type":"object","properties":{},"additionalProperties":false}"#)
                .unwrap();
        no_args.output_schema = None;
        let mut bridge = Bridge::open(
            &[tool("read"), tool("subagent"), no_args],
            Path::new("/synthetic/runtime"),
        )
        .await
        .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream
            .write_all(capability.as_bytes().to_vec())
            .await
            .0
            .unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = LineReader::new(read);

        let discover = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": "ycoding-server-discover",
                "method": "server/discover",
                "params": {
                    "_meta": {
                        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                        "io.modelcontextprotocol/clientCapabilities": {"roots": {}},
                        "io.modelcontextprotocol/clientInfo": {"name": "ycoding", "version": "1.0.0"}
                    }
                }
            }),
        )
        .await;
        assert_eq!(discover["id"], "ycoding-server-discover");
        serde_json::from_value::<crate::resources::mcp::protocol::ServerJsonRpcMessage>(
            discover.clone(),
        )
        .unwrap();
        serde_json::from_value::<crate::resources::mcp::protocol::DiscoverResult>(
            discover["result"].clone(),
        )
        .unwrap();
        let result = &discover["result"];
        assert_eq!(result["resultType"], "complete");
        assert_eq!(result["ttlMs"], 0);
        assert_eq!(result["cacheScope"], "private");
        assert!(
            result["supportedVersions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|version| version == "2026-07-28")
        );
        assert_eq!(
            result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            "ycoding"
        );
        assert_eq!(result["capabilities"]["tools"]["listChanged"], true);
        assert_eq!(result["capabilities"]["resources"]["listChanged"], true);
        assert_eq!(
            result["capabilities"]["extensions"]["io.modelcontextprotocol/skills"]["directoryRead"],
            true
        );
        let instructions = result["instructions"].as_str().unwrap();
        assert!(instructions.contains("ycoding"));
        assert!(instructions.contains("Do not use `call_mcp_tool`"));
        assert!(instructions.contains("skill://ycoding-tools/SKILL.md"));

        let missing_meta = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list",
                "params": {}
            }),
        )
        .await;
        assert_eq!(missing_meta["error"]["code"], -32602);

        let unsupported = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/list",
                "params": {
                    "_meta": {
                        "io.modelcontextprotocol/protocolVersion": "2099-01-01",
                        "io.modelcontextprotocol/clientCapabilities": {}
                    }
                }
            }),
        )
        .await;
        assert_eq!(unsupported["error"]["code"], -32022);

        let listed = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(listed["result"]["resultType"], "complete");
        assert_eq!(listed["result"]["ttlMs"], 0);
        assert_eq!(listed["result"]["cacheScope"], "private");
        let names = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, ["read", "status", "subagent"]);

        let bad_cursor = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/list",
                "params": {"cursor": "bogus", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(bad_cursor["error"]["code"], -32602);

        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 6,
                        "method": "tools/call",
                        "params": {"name": "status", "_meta": modern_meta()}
                    })
                )
                .into_bytes(),
            )
            .await
            .0
            .unwrap();
        let proposal = bridge.next().await.unwrap();
        assert_eq!(proposal.name, "status");
        assert_eq!(proposal.arguments, serde_json::json!({}));
        proposal
            .reply
            .send(ToolResultPayload::text("healthy"))
            .unwrap();
        let mut line = String::new();
        read.read_line(&mut line).await.unwrap();
        let called: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(called["id"], 6);
        assert_eq!(called["result"]["resultType"], "complete");
        assert_eq!(called["result"]["content"][0]["text"], "healthy");
    }

    #[compio::test]
    async fn bridge_exposes_sep_2640_skills_and_verifies_integrity_and_frontmatter() {
        let mut execute = tool("execute");
        execute.description = "Run JavaScript code mode over YCoding tools.".into();
        let mut subagent = tool("subagent");
        subagent.description = "Launch a YCoding child Session.".into();
        let bridge = Bridge::open(
            &[tool("read"), execute, subagent],
            Path::new("/synthetic/runtime"),
        )
        .await
        .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream
            .write_all(capability.as_bytes().to_vec())
            .await
            .0
            .unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = LineReader::new(read);

        let listed = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "skills/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(listed["result"]["resultType"], "complete");
        assert_eq!(listed["result"]["ttlMs"], 0);
        assert_eq!(listed["result"]["cacheScope"], "private");
        let skills = listed["result"]["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 1);
        let raw_entry = parse_json(&skills[0].to_string()).unwrap();
        let entry = crate::resources::mcp::skills::entry(&"ycoding".into(), &raw_entry).unwrap();
        assert_eq!(entry.uri.as_str(), Some("skill://ycoding-tools/SKILL.md"));
        assert_eq!(entry.frontmatter.name.as_str(), Some("ycoding-tools"));

        let fetched = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "skills/get",
                "params": {"uri": "skill://ycoding-tools/SKILL.md", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(fetched["result"]["resultType"], "complete");
        assert_eq!(fetched["result"]["ttlMs"], 0);
        assert_eq!(fetched["result"]["cacheScope"], "private");
        assert_eq!(fetched["result"]["skill"], skills[0]);

        let unknown_skill = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "skills/get",
                "params": {"uri": "skill://missing/SKILL.md", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(unknown_skill["error"]["code"], -32602);

        let resources = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "resources/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(resources["result"]["resultType"], "complete");
        assert_eq!(resources["result"]["ttlMs"], 0);
        assert_eq!(resources["result"]["cacheScope"], "private");
        let uris = resources["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["uri"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            uris,
            [
                "skill://ycoding-tools/SKILL.md",
                "skill://ycoding-tools/references/TOOLS.md",
            ]
        );

        let templates = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "resources/templates/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(templates["result"]["resultType"], "complete");
        assert_eq!(
            templates["result"]["resourceTemplates"],
            serde_json::json!([])
        );

        let root_dir = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "resources/directory/read",
                "params": {"uri": "skill://ycoding-tools", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(root_dir["result"]["resultType"], "complete");
        assert_eq!(root_dir["result"]["ttlMs"], 0);
        assert_eq!(root_dir["result"]["cacheScope"], "private");
        let entries = root_dir["result"]["resources"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|item| {
            item["uri"] == "skill://ycoding-tools/SKILL.md"
                && item["name"] == "SKILL.md"
                && item["mimeType"] == "text/markdown"
        }));
        assert!(entries.iter().any(|item| {
            item["uri"] == "skill://ycoding-tools/references"
                && item["name"] == "references"
                && item["mimeType"] == "inode/directory"
        }));

        let refs_dir = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "resources/directory/read",
                "params": {"uri": "skill://ycoding-tools/references", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(refs_dir["result"]["resultType"], "complete");
        assert_eq!(
            refs_dir["result"]["resources"][0]["uri"],
            "skill://ycoding-tools/references/TOOLS.md"
        );

        let bad_dir = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "resources/directory/read",
                "params": {"uri": "skill://ycoding-tools/../secret", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(bad_dir["error"]["code"], -32602);

        for (id, uri) in [
            (9, "skill://ycoding-tools/SKILL.md"),
            (10, "skill://ycoding-tools/references/TOOLS.md"),
        ] {
            let read_res = rpc(
                &mut read,
                &mut write,
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "resources/read",
                    "params": {"uri": uri, "_meta": modern_meta()}
                }),
            )
            .await;
            assert_eq!(read_res["result"]["resultType"], "complete");
            assert_eq!(read_res["result"]["ttlMs"], 0);
            assert_eq!(read_res["result"]["cacheScope"], "private");
            let part = &read_res["result"]["contents"][0];
            assert_eq!(part["uri"], uri);
            assert_eq!(part["mimeType"], "text/markdown");
            let text = part["text"].as_str().unwrap();
            let lossless_uri = ycoding_schema::LosslessString::from(uri);
            let lossless_text = ycoding_schema::LosslessString::from(text);
            let lossless_mime = ycoding_schema::LosslessString::from("text/markdown");
            crate::resources::mcp::skills::authorize_read(&"ycoding".into(), &entry, &lossless_uri)
                .unwrap();
            crate::resources::mcp::skills::file(&crate::resources::mcp::skills::FileInput {
                entry: &entry,
                uri: &lossless_uri,
                size: text.len(),
                digest: crate::resources::mcp::skills::digest(text.as_bytes()),
                mime_type: Some(&lossless_mime),
                text: Some(&lossless_text),
                blob: None,
            })
            .unwrap();
            if uri.ends_with("/SKILL.md") {
                let parsed = crate::resources::discovery::markdown::parse(text).unwrap();
                let frontmatter = parsed.data.json().unwrap();
                crate::resources::mcp::skills::frontmatter(&entry, &frontmatter).unwrap();
                assert!(text.contains(ANTIGRAVITY_DOWNSTREAM_CONTRACT));
                assert!(text.contains("mcp_ycoding_read"));
                assert!(text.contains("mcp_ycoding_execute"));
                assert!(text.contains("mcp_ycoding_subagent"));
                assert!(text.contains("Do not use `call_mcp_tool`"));
                assert!(text.contains("references/TOOLS.md"));
                assert!(!text.contains("mcp_ycoding_browser"));
            } else {
                assert!(text.contains("value"));
                assert!(text.contains("required"));
                assert!(text.contains("structuredContent"));
            }
        }

        let missing_resource = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "resources/read",
                "params": {"uri": "skill://ycoding-tools/missing.md", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(missing_resource["error"]["code"], -32602);
    }

    #[compio::test]
    async fn bridge_with_no_tools_publishes_empty_skill_catalog() {
        let bridge = Bridge::open(&[], Path::new("/synthetic/runtime"))
            .await
            .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream
            .write_all(capability.as_bytes().to_vec())
            .await
            .0
            .unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = LineReader::new(read);

        let listed = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "skills/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(listed["result"]["resultType"], "complete");
        assert_eq!(listed["result"]["skills"], serde_json::json!([]));

        let resources = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "resources/list",
                "params": {"_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(resources["result"]["resources"], serde_json::json!([]));

        let fetched = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "skills/get",
                "params": {"uri": "skill://ycoding-tools/SKILL.md", "_meta": modern_meta()}
            }),
        )
        .await;
        assert_eq!(fetched["error"]["code"], -32602);
    }

    #[compio::test]
    async fn claude_bridge_skill_maps_aliased_mcp_names_to_ycoding_tools() {
        let mut first = tool("tool_0");
        first.description = "read: Read a file from the workspace.".into();
        let mut second = tool("tool_1");
        second.description = "subagent: Launch a YCoding child Session.".into();
        let bridge = Bridge::open_for_claude_with_names(
            &[("read".to_owned(), first), ("subagent".to_owned(), second)],
            Path::new("/synthetic/runtime"),
        )
        .await
        .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream
            .write_all(capability.as_bytes().to_vec())
            .await
            .0
            .unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = LineReader::new(read);

        let init = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "claude-code", "version": "1"}
                }
            }),
        )
        .await;
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(init["result"]["serverInfo"]["name"], "ycoding");
        assert_eq!(
            init["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/skills"]["directoryRead"],
            true
        );

        let listed = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "skills/list"}),
        )
        .await;
        assert_eq!(listed["result"]["skills"].as_array().unwrap().len(), 1);

        let skill_md = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "resources/read",
                "params": {"uri": "skill://ycoding-tools/SKILL.md"}
            }),
        )
        .await;
        let text = skill_md["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(text.contains(DOWNSTREAM_CONTRACT));
        assert!(text.contains("mcp__ycoding__tool_0"));
        assert!(text.contains("mcp__ycoding__tool_1"));
        assert!(text.contains("`read`"));
        assert!(text.contains("`subagent`"));

        let tools = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}),
        )
        .await;
        assert!(tools["result"].get("resultType").is_none());
        assert!(tools["result"].get("ttlMs").is_none());
        assert!(tools["result"].get("cacheScope").is_none());
        assert_eq!(
            tools["result"]["tools"][0]["_meta"]["anthropic/alwaysLoad"],
            true
        );
    }

    #[compio::test]
    async fn bridge_skill_renders_interaction_workflow_for_acp_and_claude_without_retired_tools() {
        let mut acp_tool = tool("interaction");
        acp_tool.description = "interaction: Chrome and macOS UI control.".into();
        let acp_bridge = Bridge::open_with_names(
            &[("interaction".to_owned(), acp_tool)],
            Path::new("/synthetic/runtime"),
            false,
        )
        .await
        .unwrap();
        {
            let acp_catalog = acp_bridge.catalog.read().unwrap();
            let acp_skill = acp_catalog
                .skills
                .read_resource(skills::SKILL_URI)
                .expect("ACP skill")
                .content
                .as_str();
            assert!(
                acp_skill.contains("Browser and desktop interaction (`mcp_ycoding_interaction`)")
            );
            assert!(acp_skill.contains("platform: \"chrome\""));
            assert!(acp_skill.contains("platform: \"macos\""));
            assert!(!acp_skill.contains("mcp_ycoding_browser"));
            assert!(!acp_skill.contains("mcp_ycoding_computer"));
        }

        let mut claude_tool = tool("interaction");
        claude_tool.description = "interaction: Chrome and macOS UI control.".into();
        let claude_bridge = Bridge::open_for_claude_with_names(
            &[("interaction".to_owned(), claude_tool)],
            Path::new("/synthetic/runtime"),
        )
        .await
        .unwrap();
        let claude_catalog = claude_bridge.catalog.read().unwrap();
        let claude_skill = claude_catalog
            .skills
            .read_resource(skills::SKILL_URI)
            .expect("Claude skill")
            .content
            .as_str();
        assert!(
            claude_skill.contains("Browser and desktop interaction (`mcp__ycoding__interaction`)")
        );
        assert!(claude_skill.contains("platform: \"chrome\""));
        assert!(claude_skill.contains("platform: \"macos\""));
        assert!(!claude_skill.contains("mcp__ycoding__browser"));
        assert!(!claude_skill.contains("mcp__ycoding__computer"));
    }

    async fn read_json_line(read: &mut LineReader<UnixStream>) -> serde_json::Value {
        let mut line = String::new();
        let bytes = timeout(Duration::from_secs(2), read.read_line(&mut line))
            .await
            .expect("timed out waiting for MCP message")
            .unwrap();
        assert_ne!(bytes, 0, "unexpected EOF on MCP bridge");
        serde_json::from_str(&line).unwrap()
    }

    async fn wait_for_peer_count(bridge: &Bridge, expected: usize) {
        timeout(Duration::from_secs(2), async {
            loop {
                if bridge
                    .peers
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .len()
                    == expected
                {
                    break;
                }
                crate::exec::yield_now().await;
            }
        })
        .await
        .expect("timed out waiting for MCP peer registration");
    }

    #[compio::test]
    async fn bridge_update_tools_refreshes_catalog_and_notifies_peers() {
        let bridge = Bridge::open_with_names(
            &[("read".to_owned(), tool("read"))],
            Path::new("/synthetic/runtime"),
            false,
        )
        .await
        .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream
            .write_all(capability.as_bytes().to_vec())
            .await
            .0
            .unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = LineReader::new(read);

        let init = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "test-client", "version": "1"}
                }
            }),
        )
        .await;
        assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], true);
        assert_eq!(
            init["result"]["capabilities"]["resources"]["listChanged"],
            true
        );

        write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n".as_slice(),
            )
            .await
            .0
            .unwrap();
        let initial = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        )
        .await;
        let initial_names = initial["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(initial_names, ["read"]);

        wait_for_peer_count(&bridge, 1).await;

        assert!(
            !bridge
                .update_tools(&[("read".to_owned(), tool("read"))])
                .await
                .unwrap()
        );

        assert!(
            bridge
                .update_tools(&[
                    ("shell".to_owned(), tool("shell")),
                    ("glob".to_owned(), tool("glob")),
                ])
                .await
                .unwrap()
        );

        let mut notification_methods = HashSet::new();
        for _ in 0..2 {
            let notice = read_json_line(&mut read).await;
            notification_methods.insert(notice["method"].as_str().unwrap().to_owned());
        }
        assert!(notification_methods.contains("notifications/tools/list_changed"));
        assert!(notification_methods.contains("notifications/resources/list_changed"));

        let updated = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
        )
        .await;
        let updated_names = updated["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(updated_names, ["glob", "shell"]);

        let skills = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 4, "method": "skills/list"}),
        )
        .await;
        assert_eq!(skills["result"]["skills"].as_array().unwrap().len(), 1);
        let skill_md = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "resources/read",
                "params": {"uri": "skill://ycoding-tools/SKILL.md"}
            }),
        )
        .await;
        let skill_text = skill_md["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(skill_text.contains("mcp_ycoding_glob"));
        assert!(skill_text.contains("mcp_ycoding_shell"));
        assert!(!skill_text.contains("mcp_ycoding_read"));

        assert!(bridge.update_tools(&[]).await.unwrap());
        let mut empty_methods = HashSet::new();
        for _ in 0..2 {
            let notice = read_json_line(&mut read).await;
            empty_methods.insert(notice["method"].as_str().unwrap().to_owned());
        }
        assert!(empty_methods.contains("notifications/tools/list_changed"));
        assert!(empty_methods.contains("notifications/resources/list_changed"));

        let empty_tools = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 6, "method": "tools/list"}),
        )
        .await;
        assert_eq!(empty_tools["result"]["tools"], serde_json::json!([]));
        let empty_skills = rpc(
            &mut read,
            &mut write,
            serde_json::json!({"jsonrpc": "2.0", "id": 7, "method": "skills/list"}),
        )
        .await;
        assert_eq!(empty_skills["result"]["skills"], serde_json::json!([]));
    }

    #[compio::test]
    async fn bridge_output_schema_returns_structured_content_and_json_text() {
        let mut bridge = Bridge::open(&[tool("read")], Path::new("/synthetic/runtime"))
            .await
            .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream
            .write_all(capability.as_bytes().to_vec())
            .await
            .0
            .unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = LineReader::new(read);

        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {
                            "name": "read",
                            "arguments": {"value": "readme"},
                            "_meta": modern_meta()
                        }
                    })
                )
                .into_bytes(),
            )
            .await
            .0
            .unwrap();
        let proposal = bridge.next().await.unwrap();
        proposal
            .reply
            .send(ToolResultPayload::value(serde_json::json!({"ok": true})))
            .unwrap();
        let response = read_json_line(&mut read).await;
        assert_eq!(response["id"], 1);
        assert_ne!(response["result"]["isError"], true);
        assert_eq!(
            response["result"]["structuredContent"],
            serde_json::json!({"ok": true})
        );
        let content = response["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(content[0]["text"].as_str().unwrap())
                .unwrap(),
            serde_json::json!({"ok": true})
        );
    }

    #[compio::test]
    async fn bridge_multimodal_tool_result_emits_image_and_text_blocks() {
        let mut plain = tool("browser");
        plain.output_schema = None;
        let structured = tool("structured");
        let mut bridge = Bridge::open(&[plain, structured], Path::new("/synthetic/runtime"))
            .await
            .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream
            .write_all(capability.as_bytes().to_vec())
            .await
            .0
            .unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = LineReader::new(read);

        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {
                            "name": "browser",
                            "arguments": {"value": "screenshot"},
                            "_meta": modern_meta()
                        }
                    })
                )
                .into_bytes(),
            )
            .await
            .0
            .unwrap();
        let proposal = bridge.next().await.unwrap();
        proposal
            .reply
            .send(ToolResultPayload::with_media(
                serde_json::json!("Captured screenshot"),
                vec![MediaBlock {
                    mime_type: "image/png".to_owned(),
                    data: "iVBORw0KGgo=".to_owned(),
                }],
            ))
            .unwrap();
        let response = read_json_line(&mut read).await;
        let content = response["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "Captured screenshot");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["data"], "iVBORw0KGgo=");
        assert_eq!(content[1]["mimeType"], "image/png");

        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "tools/call",
                        "params": {
                            "name": "browser",
                            "arguments": {"value": "image-only"},
                            "_meta": modern_meta()
                        }
                    })
                )
                .into_bytes(),
            )
            .await
            .0
            .unwrap();
        let proposal = bridge.next().await.unwrap();
        proposal
            .reply
            .send(ToolResultPayload::with_media(
                serde_json::json!(""),
                vec![MediaBlock {
                    mime_type: "image/jpeg".to_owned(),
                    data: "/9j/4AAQ".to_owned(),
                }],
            ))
            .unwrap();
        let response = read_json_line(&mut read).await;
        let content = response["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["data"], "/9j/4AAQ");
        assert_eq!(content[0]["mimeType"], "image/jpeg");

        write
            .write_all(
                format!(
                    "{}\n",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 3,
                        "method": "tools/call",
                        "params": {
                            "name": "structured",
                            "arguments": {"value": "with-image"},
                            "_meta": modern_meta()
                        }
                    })
                )
                .into_bytes(),
            )
            .await
            .0
            .unwrap();
        let proposal = bridge.next().await.unwrap();
        proposal
            .reply
            .send(ToolResultPayload::with_media(
                serde_json::json!({"ok": true}),
                vec![MediaBlock {
                    mime_type: "image/png".to_owned(),
                    data: "iVBORw0KGgo=".to_owned(),
                }],
            ))
            .unwrap();
        let response = read_json_line(&mut read).await;
        assert_eq!(
            response["result"]["structuredContent"],
            serde_json::json!({"ok": true})
        );
        let content = response["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(content[0]["text"].as_str().unwrap())
                .unwrap(),
            serde_json::json!({"ok": true})
        );
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["data"], "iVBORw0KGgo=");
        assert_eq!(content[1]["mimeType"], "image/png");
    }

    #[compio::test]
    async fn bridge_tool_annotations_reflect_read_and_shell_semantics() {
        for claude_hints in [false, true] {
            let bridge = Bridge::open_with_names(
                &[
                    ("read".to_owned(), tool("read_alias")),
                    ("shell".to_owned(), tool("shell_alias")),
                ],
                Path::new("/synthetic/runtime"),
                claude_hints,
            )
            .await
            .unwrap();
            let socket = &bridge.relay.env[0].1;
            let capability = &bridge.relay.env[1].1;
            let mut stream = UnixStream::connect(socket).await.unwrap();
            stream
                .write_all(capability.as_bytes().to_vec())
                .await
                .0
                .unwrap();
            let (read, mut write) = stream.into_split();
            let mut read = LineReader::new(read);

            let listed = rpc(
                &mut read,
                &mut write,
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/list",
                    "params": {"_meta": modern_meta()}
                }),
            )
            .await;
            let tools = listed["result"]["tools"].as_array().unwrap();
            let read_tool = tools
                .iter()
                .find(|item| item["name"] == "read_alias")
                .unwrap();
            let shell_tool = tools
                .iter()
                .find(|item| item["name"] == "shell_alias")
                .unwrap();

            assert_eq!(read_tool["annotations"]["readOnlyHint"], true);
            assert_eq!(read_tool["annotations"]["destructiveHint"], false);
            assert_eq!(read_tool["annotations"]["idempotentHint"], true);
            assert_eq!(read_tool["annotations"]["openWorldHint"], false);

            assert_eq!(shell_tool["annotations"]["readOnlyHint"], false);
            assert_eq!(shell_tool["annotations"]["destructiveHint"], true);
            assert_eq!(shell_tool["annotations"]["openWorldHint"], false);

            if claude_hints {
                assert_eq!(read_tool["_meta"]["anthropic/alwaysLoad"], true);
                assert_eq!(read_tool["_meta"]["anthropic/maxResultSizeChars"], 500_000);
                assert_eq!(shell_tool["_meta"]["anthropic/alwaysLoad"], true);
                assert_eq!(shell_tool["_meta"]["anthropic/maxResultSizeChars"], 500_000);
            } else {
                assert!(read_tool.get("_meta").is_none());
                assert!(shell_tool.get("_meta").is_none());
            }
        }
    }

    #[compio::test]
    async fn bridge_settles_parallel_concurrent_tool_calls_simultaneously() {
        let mut plain = tool("read");
        plain.output_schema = None;
        let mut bridge = Bridge::open(&[plain], Path::new("/synthetic/runtime"))
            .await
            .unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut stream = UnixStream::connect(socket).await.unwrap();
        stream
            .write_all(capability.as_bytes().to_vec())
            .await
            .0
            .unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = LineReader::new(read);

        let _ = rpc(
            &mut read,
            &mut write,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "parallel-client", "version": "1"}
                }
            }),
        )
        .await;
        write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n".as_slice(),
            )
            .await
            .0
            .unwrap();

        let total = 40usize;
        let mut batch = String::new();
        for index in 0..total {
            batch.push_str(&format!(
                "{}\n",
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 100 + index,
                    "method": "tools/call",
                    "params": {
                        "name": "read",
                        "arguments": {"value": format!("call-{index}")}
                    }
                })
            ));
        }
        write.write_all(batch.into_bytes()).await.0.unwrap();

        let mut pending = Vec::with_capacity(total);
        for _ in 0..total {
            let proposal = timeout(Duration::from_secs(2), bridge.next())
                .await
                .expect("timed out waiting for parallel proposal")
                .unwrap();
            pending.push(proposal);
        }
        assert_eq!(pending.len(), total);

        for proposal in pending.into_iter().rev() {
            let label = proposal.arguments["value"].as_str().unwrap().to_owned();
            proposal
                .reply
                .send(ToolResultPayload::text(format!("reply-{label}")))
                .unwrap();
        }

        let mut settled = BTreeMap::new();
        for _ in 0..total {
            let response = read_json_line(&mut read).await;
            let id = response["id"].as_u64().unwrap() as usize;
            let text = response["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned();
            settled.insert(id, text);
        }
        assert_eq!(settled.len(), total);
        for index in 0..total {
            assert_eq!(
                settled.get(&(100 + index)).map(String::as_str),
                Some(format!("reply-call-{index}").as_str())
            );
        }
    }
}
