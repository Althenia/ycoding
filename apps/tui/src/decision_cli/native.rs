use super::{Result, error};
use crate::wire::{decode, encode};
use futures_util::future::LocalBoxFuture;
use serde_json::{Value, json};
use std::{collections::VecDeque, io, task::Poll};
use ycoding_client::{Client, Error, Scope, Subscription};

pub(super) async fn call(
    client: &Client,
    name: &str,
    scope: Scope,
    request: Value,
) -> Result<Value> {
    decode(
        client
            .call(name, scope, encode(request))
            .await
            .map_err(io::Error::other)?,
    )
}

pub(super) async fn machine(client: &Client, name: &str, request: Value) -> Result<Value> {
    call(client, name, Scope::Machine, request).await
}

pub(super) async fn session(client: &Client, name: &str, id: &str) -> Result<Value> {
    Ok(call(
        client,
        name,
        Scope::Session(id.into()),
        json!({"params":{"sessionID":id}}),
    )
    .await?["data"]
        .take())
}

pub(super) async fn snapshot(client: &Client, id: &str, limit: usize) -> Result<Value> {
    Ok(call(
        client,
        "session.snapshot",
        Scope::Session(id.into()),
        json!({"params":{"sessionID":id},"query":{"limit":limit}}),
    )
    .await?["data"]
        .take())
}

pub(super) async fn tasks(client: &Client, id: &str, cursor: Option<&str>) -> Result<Value> {
    let mut query = json!({"limit":10});
    if let Some(cursor) = cursor {
        query["cursor"] = json!(cursor);
    }
    Ok(call(
        client,
        "session.subagent.list",
        Scope::Session(id.into()),
        json!({"params":{"parentID":id},"query":query}),
    )
    .await?["data"]
        .take())
}

pub(super) async fn events(client: &Client) -> Result<Subscription> {
    let mut stream = client
        .subscribe(
            "event.subscribe",
            Scope::Global,
            encode(json!({"scope":{"global":{}}})),
        )
        .await
        .map_err(io::Error::other)?;
    let first = next(&mut stream).await?.ok_or_else(disconnected)?;
    if first["type"] != "server.connected" || first["sourceEpoch"] != client.source_epoch() {
        return Err(error("The server event stream is unavailable"));
    }
    Ok(stream)
}

pub(super) async fn log(
    client: &Client,
    id: &str,
    after: Option<u64>,
    follow: bool,
) -> Result<Subscription> {
    let mut query = json!({"follow":follow});
    if let Some(after) = after {
        query["after"] = json!(after);
    }
    client
        .subscribe(
            "session.log",
            Scope::Session(id.into()),
            encode(json!({"params":{"sessionID":id},"query":query})),
        )
        .await
        .map_err(io::Error::other)
}

pub(super) async fn next(stream: &mut Subscription) -> Result<Option<Value>> {
    stream
        .next()
        .await
        .map_err(io::Error::other)?
        .map(decode)
        .transpose()
}

pub(super) fn disconnected() -> io::Error {
    io::Error::other(Error::StreamInterrupted)
}

pub(super) fn source(failure: &io::Error) -> Option<&Error> {
    failure.get_ref()?.downcast_ref()
}

pub(super) fn retryable(failure: &io::Error) -> bool {
    matches!(
        source(failure),
        Some(
            Error::Transport(_)
                | Error::StreamInterrupted
                | Error::ResyncRequired(_)
                | Error::Unsent
                | Error::Unknown
        )
    )
}

pub(super) fn message(failure: &io::Error) -> String {
    if let Some(Error::Server { payload, .. }) = source(failure)
        && let Ok(data) = decode(payload.clone())
        && let Some(message) = data["message"].as_str()
    {
        return message.into();
    }
    failure.to_string()
}

pub(super) fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value[field]
        .as_str()
        .ok_or_else(|| error(format!("invalid native {field}")))
}

pub(super) fn array<'a>(value: &'a Value, field: &str) -> Result<&'a [Value]> {
    value[field]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| error(format!("invalid native {field}")))
}

pub(super) fn items(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| error("invalid native list"))
}

pub(super) fn kind(event: &Value) -> &str {
    event["type"].as_str().unwrap_or_default()
}
pub(super) fn sequence(event: &Value) -> Option<u64> {
    event["durable"]["seq"].as_u64()
}
pub(super) fn owner(event: &Value) -> Option<&str> {
    let data = &event["data"];
    data["sessionID"]
        .as_str()
        .or_else(|| data["rootSessionID"].as_str())
        .or_else(|| data["form"]["sessionID"].as_str())
}

pub(super) fn terminal(kind: &str) -> bool {
    matches!(
        kind,
        "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted"
    )
}

pub(super) type Read = (String, Result<Option<Value>>, Box<Subscription>);
type Pending = (String, LocalBoxFuture<'static, Read>);
#[derive(Default)]
pub(super) struct Readers(VecDeque<Pending>);

impl Readers {
    pub fn add(&mut self, id: String, stream: impl Into<Box<Subscription>>) {
        let mut stream = stream.into();
        self.0.push_back((
            id.clone(),
            Box::pin(async move {
                let event = next(&mut stream).await;
                (id, event, stream)
            }),
        ));
    }

    pub fn remove(&mut self, id: &str) {
        self.0.retain(|(key, _)| key != id);
    }

    pub async fn next(&mut self) -> Read {
        std::future::poll_fn(|cx| {
            for index in 0..self.0.len() {
                if let Poll::Ready(event) = self.0[index].1.as_mut().poll(cx) {
                    self.0.remove(index);
                    return Poll::Ready(event);
                }
            }
            Poll::Pending
        })
        .await
    }
}
