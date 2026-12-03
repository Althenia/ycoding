use crate::{
    Fault,
    decisions::Decisions,
    feeds::Feeds,
    lifecycle,
    native::Native,
    wire::{self, Inbound, Peer},
};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

const FRAME_LIMIT: usize = 8 * 1024 * 1024;

pub async fn serve(
    input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
    native: Arc<Native>,
    workspace: &Path,
    home: PathBuf,
) -> io::Result<()> {
    let mut input = BufReader::new(input);
    let mut bytes = Vec::new();
    let mut peer = Peer::new(home);
    let mut feeds = Feeds::default();
    loop {
        let messages = tokio::select! {
            line=read_frame(&mut input,&mut bytes)=>{
                if !line? {return Ok(())}
                let parsed=serde_json::from_slice(&bytes);bytes.clear();
                Ok(match parsed {
                    Err(_)=>vec![wire::error(&Value::Null,Fault{code:-32700,message:"Parse error".into()})],
                    Ok(frame)=>match peer.receive(frame){
                        Inbound::Ignore=>Vec::new(),Inbound::Send(frame)=>vec![frame],
                        Inbound::Answer{id,result}=>{
                            let response=match result{Ok(result)=>json!({"id":id,"result":result}),Err(error)=>json!({"id":id,"error":error})};
                            match feeds.decisions.reply(native.as_ref(),&feeds.projection,&id,&response).await {Ok(frames)=>frames,Err(err)=>vec![diagnostic(err)]}
                        },
                        Inbound::Call{id,method,params}=>match dispatch(&mut feeds,&native,workspace,&method,&params).await {
                            Ok((result,notices))=>{
                                write_frame(&mut output,&json!({"id":id,"result":result})).await?;
                                notices
                            },
                            Err(e)=>vec![wire::error(&id,e)],
                        }
                    }
                })
            }
            Some(event)=feeds.receive.recv()=> feeds.update(&native,event).await,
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
    let mut response = lifecycle::handle(native, workspace, method, params).await?;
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
            response["thread"]["turns"] = json!(feeds.projection.turns(&id));
        }
        if method == "thread/start" {
            notices.insert(
                0,
                json!({"method":"thread/started","params":{"thread":response["thread"]}}),
            );
        }
    }
    if method == "thread/read" && params["includeTurns"] == true && feeds.subscribed(thread()?) {
        response["thread"]["turns"] = json!(feeds.projection.turns(thread()?));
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

fn diagnostic(e: Fault) -> Value {
    json!({"method":"warning","params":{"message":e.message}})
}
async fn write_frame(output: &mut (impl AsyncWrite + Unpin), frame: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(frame)?;
    bytes.push(b'\n');
    output.write_all(&bytes).await?;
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
        input.consume(len + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(true);
        }
    }
}
