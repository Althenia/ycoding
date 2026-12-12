use crate::{
    Fault, Runtime,
    decisions::Decisions,
    feeds::Feeds,
    lifecycle,
    native::Native,
    wire::{self, Inbound, Peer},
};
use compio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, compat::AsyncReadStream},
    runtime::{JoinError, JoinHandle},
};
use futures_util::{AsyncBufRead, AsyncBufReadExt, FutureExt};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::Poll,
};

const FRAME_LIMIT: usize = 8 * 1024 * 1024;

struct McpJob {
    thread: String,
    call: bool,
    task: JoinHandle<(Value, Result<Value, Fault>)>,
}

pub async fn serve(
    input: impl AsyncRead + Unpin + 'static,
    mut output: impl AsyncWrite,
    native: Arc<Native>,
    workspace: &Path,
    home: PathBuf,
) -> io::Result<()> {
    let mut input = std::pin::pin!(AsyncReadStream::new(input));
    let mut bytes = Vec::new();
    let mut peer = Peer::new(home);
    let mut feeds = Feeds::default();
    let mut mcp_requests = HashMap::<String, McpJob>::new();
    loop {
        let messages = futures_util::select! {
            line = read_frame(&mut input, &mut bytes).fuse() => {
                if !line? {return Ok(())}
                let parsed=serde_json::from_slice(&bytes);bytes.clear();
                Ok(match parsed {
                    Err(_)=>vec![wire::error(&Value::Null,Fault{code:-32700,message:"Parse error".into()})],
                    Ok(frame)=>match peer.receive(frame){
                        Inbound::Ignore=>Vec::new(),Inbound::Send(frame)=>vec![frame],
                        Inbound::Cancel(id)=> {
                            if mcp_requests.remove(&id.to_string()).is_some() {
                                vec![wire::error(&id, Fault{code:-32800,message:"MCP request cancelled; an already dispatched tool may have settled".into()})]
                            } else { vec![] }
                        },
                        Inbound::Answer{id,result}=>{
                            let response=match result{Ok(result)=>json!({"id":id,"result":result}),Err(error)=>json!({"id":id,"error":error})};
                            match feeds.decisions.reply(native.as_ref(),&feeds.projection,&id,&response).await {Ok(frames)=>frames,Err(err)=>vec![diagnostic(err)]}
                        },
                        Inbound::Call{id,..} if mcp_requests.contains_key(&id.to_string()) => {
                            vec![wire::error(&Value::Null,Fault::invalid("Request ID is already active"))]
                        },
                        Inbound::Call{id,method,params} if matches!(method.as_str(), "mcpServerStatus/list" | "mcpServer/tool/call") => {
                            match plan_mcp(&feeds, &method, &params) {
                                Ok(request) if mcp_requests.len() < 16 && (!request.is_call() || !mcp_requests.values().any(|job| job.call && job.thread == request.thread)) => {
                                    let native = native.clone();
                                    let key = id.to_string();
                                    let thread = request.thread.clone();
                                    let call = request.is_call();
                                    let task = compio::runtime::spawn(async move {
                                        let result = run_mcp(&native, request).await;
                                        (id, result)
                                    });
                                    mcp_requests.insert(key, McpJob { thread, call, task });
                                    vec![]
                                }
                                Ok(_) => vec![wire::error(&id, Fault::invalid("A direct MCP call is already active or the connection is busy"))],
                                Err(err) => vec![wire::error(&id, err)],
                            }
                        },
                        Inbound::Call{id,method,params}=> {
                            let thread = params["threadId"].as_str();
                            if matches!(method.as_str(), "thread/unsubscribe" | "thread/archive") {
                                let targets = mcp_requests.iter().filter(|(_, job)| Some(job.thread.as_str()) == thread).map(|(key, _)| key.clone()).collect::<Vec<_>>();
                                for key in targets {
                                    if mcp_requests.remove(&key).is_some() {
                                        let id = serde_json::from_str(&key)?;
                                        write_frame(&mut output, &wire::error(&id, Fault {code:-32800,message:"MCP request cancelled by thread lifecycle".into()})).await?;
                                    }
                                }
                            }
                            if matches!(method.as_str(), "turn/start" | "turn/steer" | "thread/resume" | "thread/unarchive")
                                && mcp_requests.values().any(|job| job.call && Some(job.thread.as_str()) == thread) {
                                vec![wire::error(&id, Fault::invalid("Wait for the direct MCP call to settle or cancel it first"))]
                            } else { match dispatch(&mut feeds,&native,workspace,&method,&params).await {
                            Ok((result,notices))=>{
                                write_frame(&mut output,&json!({"id":id,"result":result})).await?;
                                notices
                            },
                            Err(e)=>vec![wire::error(&id,e)],
                        }} }
                    }
                })
            }
            event = feeds.receive.recv().fuse() => match event {
                Ok(event) => feeds.update(&native, event).await,
                Err(_) => continue,
            },
            joined = next_mcp_job(&mut mcp_requests).fuse() => {
                match joined {
                    Ok((id, result)) => {
                        let frame = match result { Ok(result) => json!({"id":id,"result":result}), Err(err) => wire::error(&id, err) };
                        write_frame(&mut output, &frame).await?;
                    }
                    Err(JoinError::Panicked(_)) => return Err(io::Error::other("Direct MCP task failed")),
                    Err(JoinError::Cancelled) => {}
                }
                continue;
            },
        };
        let messages = match messages {
            Ok(frames) => feeds.before_publish(&native, frames).await,
            Err(error) => Err(error),
        };
        let messages = match messages {
            Ok(frames) => frames,
            Err(error) => {
                write_frame(&mut output, &diagnostic(error)).await?;
                return Err(io::Error::other(
                    "Native event stream requires reconnect and resume",
                ));
            }
        };
        for frame in messages {
            if frame.get("method").is_none() || peer.publish(&frame) {
                write_frame(&mut output, &frame).await?;
            }
        }
    }
}

struct McpRequest {
    thread: String,
    operation: McpOperation,
    body: Value,
}

enum McpOperation {
    List { connector: Option<String> },
    Call,
}

impl McpRequest {
    fn is_call(&self) -> bool {
        matches!(self.operation, McpOperation::Call)
    }
}

fn plan_mcp(feeds: &Feeds, method: &str, params: &Value) -> Result<McpRequest, Fault> {
    let field = |key: &str| {
        params[key]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| Fault::invalid(&format!("Invalid or missing {key}")))
    };
    let optional = |key: &str| {
        if params[key].is_null() {
            Ok(None)
        } else {
            field(key).map(Some)
        }
    };
    let thread = field("threadId")?;
    if !feeds.subscribed(&thread) {
        return Err(Fault::invalid(
            "Start or resume this thread before using direct MCP",
        ));
    }
    if !params["environmentId"].is_null() {
        return Err(Fault::invalid("Direct MCP does not support environmentId"));
    }
    if !params["cwd"].is_null() {
        return Err(Fault::invalid(
            "Direct MCP uses the stored Session placement",
        ));
    }
    let meta = &params["_meta"];
    if ["thread_id", "threadId"].iter().any(|key| {
        meta.get(*key)
            .is_some_and(|id| id.as_str() != Some(thread.as_str()))
    }) {
        return Err(Fault::invalid("MCP metadata does not match threadId"));
    }
    let (operation, body) = if method == "mcpServer/tool/call" {
        if !params["connectorId"].is_null() {
            return Err(Fault::invalid(
                "Direct MCP calls do not support connectorId",
            ));
        }
        let arguments = if params["arguments"].is_null() {
            json!({})
        } else {
            params["arguments"].clone()
        };
        if !arguments.is_object() {
            return Err(Fault::invalid("MCP arguments must be an object"));
        }
        (
            McpOperation::Call,
            json!({"server":field("server")?,"tool":field("tool")?,"arguments":arguments}),
        )
    } else {
        let mut body = json!({});
        if let Some(server) = optional("serverName")? {
            body["server"] = json!(server);
        }
        if let Some(cursor) = optional("cursor")? {
            body["cursor"] = json!(cursor);
        }
        if !params["limit"].is_null() {
            body["limit"] = json!(
                params["limit"]
                    .as_u64()
                    .filter(|limit| (1..=100).contains(limit))
                    .ok_or_else(|| Fault::invalid("Invalid MCP page limit"))?
            );
        }
        match optional("detail")?.as_deref() {
            None | Some("full") => {}
            Some("toolsAndAuthOnly") => body["toolsOnly"] = Value::Bool(true),
            _ => return Err(Fault::invalid("Invalid MCP detail")),
        }
        (
            McpOperation::List {
                connector: optional("connectorId")?,
            },
            body,
        )
    };
    Ok(McpRequest {
        thread,
        operation,
        body,
    })
}

async fn run_mcp(native: &Native, mut request: McpRequest) -> Result<Value, Fault> {
    let info = native.authorize(&request.thread).await?;
    if !info["time"]["archived"].is_null() {
        return Err(Fault::invalid("Archived threads cannot use direct MCP"));
    }
    request.body["target"] = json!({"sessionID":request.thread,"expectedDirectory":info["location"]["directory"],"expectedProjectID":info["projectID"]});
    let mut response = native
        .call(
            if request.is_call() {
                "native.mcp.call"
            } else {
                "native.mcp.list"
            },
            ycoding_client::Scope::Session(request.thread),
            request.body,
        )
        .await?;
    if let McpOperation::List {
        connector: Some(connector),
    } = request.operation
    {
        let servers = response["data"]
            .as_array_mut()
            .ok_or_else(|| Fault::internal("Invalid Runtime MCP server list"))?;
        for server in servers {
            let tools = server["tools"]
                .as_object_mut()
                .ok_or_else(|| Fault::internal("Invalid Runtime MCP tool map"))?;
            tools.retain(|_, tool| {
                ["connector_id", "connectorId"]
                    .iter()
                    .any(|key| tool["_meta"][*key].as_str() == Some(connector.as_str()))
            });
        }
    }
    Ok(response)
}

async fn dispatch(
    feeds: &mut Feeds,
    native: &Native,
    workspace: &Path,
    method: &str,
    params: &Value,
) -> Result<(Value, Vec<Value>), Fault> {
    let thread = || {
        params["threadId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Fault::invalid("Missing threadId"))
    };
    match method {
        "thread/loaded/list" => {
            let page = loaded(feeds, params)?;
            return Ok((page, vec![]));
        }
        "thread/unsubscribe" => {
            let id = thread()?;
            let status = if feeds.close(id) {
                "unsubscribed"
            } else {
                "notSubscribed"
            };
            return Ok((json!({"status":status}), vec![]));
        }
        "ycoding/artifact/read" => {
            let id = thread()?;
            if !feeds.subscribed(id) {
                return Err(Fault::invalid(
                    "Resume this thread before reading attachments",
                ));
            }
            return Ok((
                Decisions::artifact(native, method, id, params).await?,
                vec![],
            ));
        }
        "turn/start" | "turn/steer" | "turn/interrupt" if !feeds.subscribed(thread()?) => {
            return Err(Fault::invalid("Start or resume this thread first"));
        }
        _ => {}
    }
    let resident_turns =
        method == "thread/resume" || (method == "thread/read" && feeds.subscribed(thread()?));
    let mut response =
        lifecycle::handle_with_resident(native, workspace, method, params, resident_turns).await?;
    let mut notices = Vec::new();
    if matches!(method, "thread/start" | "thread/resume") {
        let id = response["thread"]["id"]
            .as_str()
            .ok_or_else(|| Fault::internal("Native thread response has no id"))?
            .to_owned();
        match feeds.open(native, &id).await {
            Ok(frames) => notices.extend(frames),
            Err(e) => {
                feeds.close(&id);
                return Err(Fault::internal(&format!(
                    "Thread {id} exists, but could not attach: {}. Resume this thread rather than starting another.",
                    e.message
                )));
            }
        }
        if params["excludeTurns"] != true {
            lifecycle::set_turns(&mut response["thread"], feeds.projection.turns(&id));
        }
        if method == "thread/start" {
            notices.insert(
                0,
                json!({"method":"thread/started","params":{"thread":response["thread"]}}),
            );
        }
    }
    if method == "thread/read" && params["includeTurns"] == true && feeds.subscribed(thread()?) {
        lifecycle::set_turns(&mut response["thread"], feeds.projection.turns(thread()?));
    }
    if method == "thread/archive" {
        feeds.close(thread()?);
        notices.push(json!({"method":"thread/archived","params":{"threadId":thread()?}}));
    }
    Ok((response, notices))
}

fn loaded(feeds: &Feeds, params: &Value) -> Result<Value, Fault> {
    let after = match params.get("cursor") {
        Some(v) if !v.is_null() => {
            Some(v.as_str().ok_or_else(|| Fault::invalid("Invalid cursor"))?)
        }
        _ => None,
    };
    let limit = match params.get("limit") {
        Some(v) if !v.is_null() => v
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| Fault::invalid("Invalid limit"))?,
        _ => 100,
    };
    let mut it = feeds
        .loaded()
        .filter(|id| after.is_none_or(|after| id.as_str() > after));
    let data: Vec<_> = it
        .by_ref()
        .take(limit.min(usize::MAX as u64) as usize)
        .collect();
    Ok(json!({"nextCursor":it.next().and(data.last()),"data":data}))
}

async fn next_mcp_job(
    jobs: &mut HashMap<String, McpJob>,
) -> Result<(Value, Result<Value, Fault>), JoinError> {
    if jobs.is_empty() {
        std::future::pending().await
    }
    std::future::poll_fn(|cx| {
        let done = jobs
            .iter_mut()
            .find_map(|(key, job)| match Pin::new(&mut job.task).poll(cx) {
                Poll::Ready(result) => Some((key.clone(), result)),
                Poll::Pending => None,
            });
        if let Some((key, result)) = done {
            jobs.remove(&key);
            Poll::Ready(result)
        } else {
            Poll::Pending
        }
    })
    .await
}

fn diagnostic(e: Fault) -> Value {
    json!({"method":"warning","params":{"message":e.message}})
}
async fn write_frame(output: &mut impl AsyncWrite, frame: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(frame)?;
    bytes.push(b'\n');
    output.write_all(bytes).await.0?;
    output.flush().await
}
async fn read_frame(
    input: &mut (impl AsyncBufRead + Unpin),
    bytes: &mut Vec<u8>,
) -> io::Result<bool> {
    loop {
        let buf = input.fill_buf().await?;
        if buf.is_empty() {
            return Ok(!bytes.is_empty());
        }
        let newline = buf.iter().position(|b| *b == b'\n');
        let len = newline.unwrap_or(buf.len());
        if bytes.len() + len > FRAME_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "App-server frame exceeds size limit",
            ));
        }
        bytes.extend_from_slice(&buf[..len]);
        input.consume_unpin(len + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(true);
        }
    }
}
