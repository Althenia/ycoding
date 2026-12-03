#[cfg(unix)]
use rmcp::{
    RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
};
#[cfg(unix)]
use std::{
    collections::{BTreeMap, HashSet},
    os::unix::fs::DirBuilderExt,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};
use std::{
    io,
    path::{Path, PathBuf},
};
use tokio::sync::{mpsc, oneshot};
#[cfg(unix)]
use tokio::{
    io::{AsyncRead, AsyncReadExt, ReadBuf},
    net::UnixListener,
    sync::watch,
    task::JoinHandle,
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
    pub cancelled: tokio_util::sync::CancellationToken,
    pub reply: oneshot::Sender<Result<serde_json::Value, String>>,
}

pub struct Bridge {
    relay: Relay,
    proposals: mpsc::Receiver<Proposal>,
    #[cfg(unix)]
    task: JoinHandle<()>,
    #[cfg(unix)]
    directory: PathBuf,
}

#[cfg(unix)]
#[derive(Clone)]
struct Handler {
    tools: Arc<BTreeMap<String, Tool>>,
    validators: Arc<BTreeMap<String, jsonschema::Validator>>,
    output_validators: Arc<BTreeMap<String, jsonschema::Validator>>,
    proposals: mpsc::Sender<Proposal>,
    active: Arc<Mutex<HashSet<String>>>,
    native: Arc<Mutex<BTreeMap<String, NativeCall>>>,
}

#[cfg(unix)]
struct NativeCall {
    name: String,
    arguments: serde_json::Value,
    result: watch::Receiver<Option<Result<serde_json::Value, String>>>,
}

#[cfg(unix)]
struct LimitedRead<R> {
    reader: R,
    line_bytes: usize,
}

#[cfg(unix)]
impl<R: AsyncRead + Unpin> AsyncRead for LimitedRead<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let start = buf.filled().len();
        match Pin::new(&mut self.reader).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let mut exceeded = false;
                for byte in &buf.filled()[start..] {
                    if *byte == b'\n' {
                        self.line_bytes = 0;
                    } else {
                        self.line_bytes += 1;
                    }
                    if self.line_bytes > 8 * 1024 * 1024 {
                        exceeded = true;
                        break;
                    }
                }
                if exceeded {
                    buf.set_filled(start);
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "MCP message exceeds limit",
                    )));
                }
                Poll::Ready(Ok(()))
            }
            other => other,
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
impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.tools.values().cloned().collect(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if !self.tools.contains_key(request.name.as_ref()) {
            return Err(ErrorData::invalid_params("Unknown tool", None));
        }
        let arguments =
            serde_json::Value::Object(request.arguments.ok_or_else(|| {
                ErrorData::invalid_params("Tool arguments must be an object", None)
            })?);
        if !self.validators[request.name.as_ref()].is_valid(&arguments) {
            return Err(ErrorData::invalid_params(
                "Tool arguments do not match the schema",
                None,
            ));
        }
        let native_tool_use_id = match context.meta.0.0.get("claudecode/toolUseId") {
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
        let id = serde_json::to_string(&context.id)
            .map_err(|_| ErrorData::internal_error("Invalid request ID", None))?;
        {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if active.len() >= 32 || !active.insert(id.clone()) {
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
        let name = request.name.into_owned();
        let mut result = {
            let mut native = self
                .native
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let existing = native_tool_use_id.as_ref().and_then(|id| native.get(id));
            if let Some(existing) = existing {
                if existing.name != name || existing.arguments != arguments {
                    return Err(ErrorData::invalid_params(
                        "Conflicting native tool use ID",
                        None,
                    ));
                }
                existing.result.clone()
            } else {
                if native_tool_use_id.is_some() && native.len() >= 4096 {
                    return Err(ErrorData::internal_error(
                        "Native tool use ID limit reached",
                        None,
                    ));
                }
                let (reply, incoming) = oneshot::channel();
                let cancellation = context.ct.clone();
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
                tokio::spawn(async move {
                    tokio::select! {
                        biased;
                        value = incoming => if let Ok(value) = value { outgoing.send_replace(Some(value)); },
                        _ = dispatcher.closed() => cancellation.cancel(),
                    }
                });
                if let Some(native_id) = native_tool_use_id {
                    native.insert(
                        native_id,
                        NativeCall {
                            name: name.clone(),
                            arguments,
                            result: result.clone(),
                        },
                    );
                }
                result
            }
        };
        tokio::select! {
            _ = context.ct.cancelled() => Err(ErrorData::internal_error("Tool call cancelled", None)),
            changed = result.wait_for(|value| value.is_some()) => match changed.ok().and_then(|value| value.clone()) {
                Some(Ok(value)) => {
                    if let Some(validator) = self.output_validators.get(&name) {
                        if !value.is_object() || !validator.is_valid(&value) {
                            return Ok(CallToolResult::error(vec![ContentBlock::text("Tool result does not match its output schema")]).into());
                        }
                        let mut response = CallToolResult::success(Vec::new());
                        response.structured_content = Some(value);
                        Ok(response.into())
                    } else {
                        let text = value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string());
                        Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
                    }
                },
                Some(Err(message)) => Ok(CallToolResult::error(vec![ContentBlock::text(message)]).into()),
                None => Err(ErrorData::internal_error("Tool call cancelled", None)),
            }
        }
    }
}

impl Bridge {
    #[cfg(unix)]
    pub fn open(definitions: &[ToolDefinition], runtime: &Path) -> io::Result<Self> {
        Self::open_with_options(definitions, runtime, false)
    }

    #[cfg(unix)]
    pub fn open_for_claude(definitions: &[ToolDefinition], runtime: &Path) -> io::Result<Self> {
        Self::open_with_options(definitions, runtime, true)
    }

    #[cfg(unix)]
    fn open_with_options(
        definitions: &[ToolDefinition],
        runtime: &Path,
        claude_hints: bool,
    ) -> io::Result<Self> {
        let mut tools = BTreeMap::new();
        let mut validators = BTreeMap::new();
        let mut output_validators = BTreeMap::new();
        for definition in definitions {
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
            let schema = schema
                .as_object()
                .ok_or_else(|| io::Error::other("Tool schema must be an object"))?
                .clone();
            let validator = jsonschema::options()
                .offline()
                .build(&serde_json::Value::Object(schema.clone()))
                .map_err(io::Error::other)?;
            validators.insert(name.clone(), validator);
            let mut tool = Tool::new(name.clone(), description, schema);
            if claude_hints {
                let mut annotations = rmcp::model::ToolAnnotations::default();
                annotations.read_only_hint = Some(false);
                tool.annotations = Some(annotations);
                let mut meta = rmcp::model::MetaObject::new();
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
            if name.is_empty() || tools.insert(name, tool).is_some() {
                return Err(io::Error::other("Duplicate or empty tool name"));
            }
        }
        let random = crate::platform::random::<32>()?;
        let capability = random
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let directory_id = crate::platform::random::<8>()?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let directory = std::env::temp_dir().join(format!("yc-mcp-{directory_id}"));
        std::fs::DirBuilder::new().mode(0o700).create(&directory)?;
        let socket = directory.join("bridge.sock");
        let listener = match UnixListener::bind(&socket) {
            Ok(listener) => listener,
            Err(error) => {
                let _ = std::fs::remove_dir(&directory);
                return Err(error);
            }
        };
        let (sender, proposals) = mpsc::channel(32);
        let handler = Handler {
            tools: Arc::new(tools),
            validators: Arc::new(validators),
            output_validators: Arc::new(output_validators),
            proposals: sender,
            active: Arc::new(Mutex::new(HashSet::new())),
            native: Arc::new(Mutex::new(BTreeMap::new())),
        };
        let secret = capability.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut supplied = [0u8; 64];
                if !matches!(
                    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut supplied))
                        .await,
                    Ok(Ok(_))
                ) || supplied
                    .iter()
                    .zip(secret.as_bytes())
                    .fold(0u8, |difference, (a, b)| difference | (a ^ b))
                    != 0
                {
                    continue;
                }
                let (read, write) = stream.into_split();
                let read = LimitedRead {
                    reader: read,
                    line_bytes: 0,
                };
                if let Ok(service) = handler.clone().serve((read, write)).await {
                    let _ = service.waiting().await;
                }
            }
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
            task,
            directory,
        })
    }

    #[cfg(not(unix))]
    pub fn open(_: &[ToolDefinition], _: &Path) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The provider MCP relay requires Unix sockets",
        ))
    }

    #[cfg(not(unix))]
    pub fn open_for_claude(definitions: &[ToolDefinition], runtime: &Path) -> io::Result<Self> {
        Self::open(definitions, runtime)
    }

    pub fn relay(&self) -> &Relay {
        &self.relay
    }
    pub async fn next(&mut self) -> Option<Proposal> {
        while let Some(proposal) = self.proposals.recv().await {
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
        let _ = std::fs::remove_file(self.directory.join("bridge.sock"));
        let _ = std::fs::remove_dir(&self.directory);
    }
}

#[cfg(all(test, not(unix)))]
#[test]
fn provider_relay_requires_unix_sockets() {
    assert!(matches!(
        Bridge::open(&[], Path::new("ycoding-runtime")),
        Err(error) if error.kind() == io::ErrorKind::Unsupported
    ));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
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

    #[tokio::test]
    async fn bridge_rejects_duplicate_declarations() {
        assert!(
            Bridge::open(
                &[tool("read"), tool("read")],
                std::path::Path::new("/synthetic/runtime")
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn bridge_rejects_oversized_messages() {
        let bytes = vec![b'x'; 8 * 1024 * 1024 + 1];
        let mut input = LimitedRead {
            reader: bytes.as_slice(),
            line_bytes: 0,
        };
        let mut output = Vec::new();
        assert_eq!(
            input.read_to_end(&mut output).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[tokio::test]
    async fn relay_reconnects_to_the_same_bridge_after_stdio_eof() {
        let bridge = Bridge::open(&[tool("read")], Path::new("/synthetic/runtime")).unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        for _ in 0..2 {
            let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
            stream.write_all(capability.as_bytes()).await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut read = BufReader::new(read);
            write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n").await.unwrap();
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

    #[tokio::test]
    async fn bridge_authenticates_lists_and_correlates_calls() {
        let mut plain = tool("plain");
        plain.output_schema = None;
        let mut bridge =
            Bridge::open(&[tool("read"), plain], Path::new("/synthetic/runtime")).unwrap();
        let socket = &bridge.relay.env[0].1;
        let capability = &bridge.relay.env[1].1;
        let mut rejected = tokio::net::UnixStream::connect(socket).await.unwrap();
        rejected.write_all(&[b'0'; 64]).await.unwrap();
        let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
        stream.write_all(capability.as_bytes()).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        let mut line = String::new();
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"1\"}}}\n").await.unwrap();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 1);
        assert!(response.get("result").is_some());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n").await.unwrap();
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
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"synthetic\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_test\"}}}\n").await.unwrap();
        let proposal = bridge.next().await.unwrap();
        assert_eq!(proposal.name, "read");
        assert_eq!(proposal.native_tool_use_id.as_deref(), Some("toolu_test"));
        assert_eq!(proposal.arguments["value"], "synthetic");
        proposal
            .reply
            .send(Ok(serde_json::json!({"ok":true})))
            .unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 3);
        assert_eq!(
            response["result"]["structuredContent"],
            serde_json::json!({"ok": true})
        );
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"synthetic\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_test\"}}}\n{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"different\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_test\"}}}\n").await.unwrap();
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
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/call\",\"params\":{\"name\":\"plain\",\"arguments\":{\"value\":\"plain\"}}}\n").await.unwrap();
        bridge
            .next()
            .await
            .unwrap()
            .reply
            .send(Ok(serde_json::json!("plain result")))
            .unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["result"]["content"][0]["text"], "plain result");
        assert!(response["result"].get("structuredContent").is_none());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{}}}\n{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"tools/call\",\"params\":{\"name\":\"unknown\",\"arguments\":{}}}\n").await.unwrap();
        for _ in 0..2 {
            line.clear();
            read.read_line(&mut line).await.unwrap();
            let response: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert!(matches!(response["id"].as_i64(), Some(7 | 8)));
            assert!(response.get("error").is_some());
        }
        assert!(bridge.proposals.try_recv().is_err());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"bad-output\"}}}\n").await.unwrap();
        let invalid = bridge.next().await.unwrap();
        invalid
            .reply
            .send(Ok(serde_json::json!("not an object")))
            .unwrap();
        line.clear();
        read.read_line(&mut line).await.unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 9);
        assert_eq!(response["result"]["isError"], true);
        assert!(response["result"].get("structuredContent").is_none());
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"pending\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_cancelled\"}}}\n").await.unwrap();
        let pending = bridge.next().await.unwrap();
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":6,\"reason\":\"test\"}}\n").await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), pending.cancelled.cancelled())
            .await
            .unwrap();
        pending
            .reply
            .send(Ok(serde_json::json!({"ok": true})))
            .unwrap();
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"pending\"},\"_meta\":{\"claudecode/toolUseId\":\"toolu_cancelled\"}}}\n").await.unwrap();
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
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":12,\"method\":\"tools/call\",\"params\":{\"name\":\"read\",\"arguments\":{\"value\":\"shutdown\"}}}\n").await.unwrap();
        let mut pending = bridge.next().await.unwrap();
        drop(bridge);
        tokio::time::timeout(Duration::from_secs(2), pending.reply.closed())
            .await
            .unwrap();
    }
}
