use crate::Location;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use url::Url;

const LIMIT: usize = 64 * 1024;
pub const TIMEOUT: Duration = Duration::from_secs(8);

#[cfg(test)]
mod tests;

fn invalid() -> io::Error {
    io::Error::other("Invalid terminal response")
}

pub fn place(location: &Location) -> Value {
    let mut result = json!({"directory": location.directory});
    if let Some(workspace) = &location.workspace_id {
        result["workspace"] = json!(workspace);
    }
    result
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Owner {
    Agent,
    User,
    Paused,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Control {
    Take,
    Pause,
    Agent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Binding {
    pub generation: u64,
    pub fence: u64,
    pub owner: Owner,
}

impl Binding {
    fn access(self) -> &'static str {
        if self.owner == Owner::User {
            "control"
        } else {
            "inspect"
        }
    }

    pub fn permits(self, action: Control) -> bool {
        matches!(
            (self.owner, action),
            (Owner::User, Control::Pause)
                | (Owner::Agent | Owner::Paused, Control::Take)
                | (Owner::Paused, Control::Agent)
        )
    }
}

pub struct Target<'a> {
    pub location: &'a Location,
    pub session: &'a str,
    pub id: &'a str,
}

impl Target<'_> {
    fn scope(&self, mut request: Value) -> Value {
        request["params"] = json!({"ptyID": self.id});
        request["query"]["location"] = place(self.location);
        request
    }

    pub fn info_request(&self) -> Value {
        self.scope(json!({"query":{"sessionID": self.session}}))
    }

    fn response<'a>(&self, response: &'a Value) -> io::Result<&'a Value> {
        let location = &response["location"];
        if location["directory"].as_str() != Some(self.location.directory.as_str())
            || location["workspaceID"].as_str() != self.location.workspace_id.as_deref()
        {
            return Err(invalid());
        }
        response.get("data").ok_or_else(invalid)
    }

    pub fn info<'a>(&self, response: &'a Value) -> io::Result<(&'a Value, Binding)> {
        let info = self.response(response)?;
        if info["id"].as_str() != Some(self.id) || info["sessionID"].as_str() != Some(self.session)
        {
            return Err(invalid());
        }
        let positive = |value: &Value| {
            value
                .as_u64()
                .filter(|n| (1..=9_007_199_254_740_991).contains(n))
                .ok_or_else(invalid)
        };
        let owner = match info["control"]["owner"].as_str() {
            Some("agent") => Owner::Agent,
            Some("paused") => Owner::Paused,
            Some("user") => Owner::User,
            _ => return Err(invalid()),
        };
        Ok((
            info,
            Binding {
                generation: positive(&info["generation"])?,
                fence: positive(&info["control"]["fence"])?,
                owner,
            },
        ))
    }

    pub fn ticket_request(&self, binding: Binding) -> Value {
        let mut payload = json!({"sessionID":self.session,"generation":binding.generation,"access":binding.access()});
        if binding.owner == Owner::User {
            payload["expectedFence"] = json!(binding.fence);
        }
        self.scope(json!({"headers":{"x_ycoding_ticket":"1"},"payload":payload}))
    }

    pub fn control_request(&self, binding: Binding, action: Control) -> Value {
        let action = match action {
            Control::Take => "take",
            Control::Pause => "pause",
            Control::Agent => "agent",
        };
        self.scope(json!({"payload":{"sessionID":self.session,"generation":binding.generation,"expectedFence":binding.fence,"action":action}}))
    }

    pub fn size_request(&self, binding: Binding, rows: u16, cols: u16) -> Value {
        self.scope(json!({"payload":{"sessionID":self.session,"generation":binding.generation,"expectedFence":binding.fence,"actor":"user","size":{"rows":rows.clamp(1,200),"cols":cols.clamp(1,500)}}}))
    }

    pub async fn connect(
        &self,
        origin: &Url,
        response: &Value,
        binding: Binding,
        offset: u64,
    ) -> io::Result<Socket> {
        let token = self.response(response)?;
        let fence = (binding.owner == Owner::User).then_some(binding.fence);
        if token["generation"].as_u64() != Some(binding.generation)
            || token["access"] != binding.access()
            || token["fence"].as_u64() != fence
        {
            return Err(invalid());
        }
        let ticket = token["ticket"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(invalid)?;
        let mut url = origin.clone();
        let scheme = match origin.scheme() {
            "https" => "wss",
            "http" => "ws",
            _ => return Err(invalid()),
        };
        url.set_scheme(scheme).map_err(|_| invalid())?;
        url.path_segments_mut()
            .map_err(|_| invalid())?
            .clear()
            .extend(["api", "pty", self.id, "connect"]);
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("location[directory]", &self.location.directory);
            if let Some(workspace) = &self.location.workspace_id {
                query.append_pair("location[workspace]", workspace);
            }
            query
                .append_pair("sessionID", self.session)
                .append_pair("generation", &binding.generation.to_string())
                .append_pair("access", binding.access())
                .append_pair("offset", &offset.to_string());
            if let Some(fence) = fence {
                query.append_pair("fence", &fence.to_string());
            }
            query.append_pair("ticket", ticket);
        }
        let limits = WebSocketConfig::default()
            .max_message_size(Some(LIMIT + 1))
            .max_frame_size(Some(LIMIT + 1));
        tokio::time::timeout(
            TIMEOUT,
            tokio_tungstenite::connect_async_with_config(url.as_str(), Some(limits), false),
        )
        .await
        .map_err(|_| io::Error::other("Terminal attachment timed out"))?
        .map(|(socket, _)| Socket { socket, binding })
        .map_err(|_| io::Error::other("Terminal attachment unavailable"))
    }
}

pub struct Socket {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    binding: Binding,
}

impl Socket {
    pub async fn next(&mut self) -> io::Result<Vec<u8>> {
        loop {
            let message = self.socket.next().await;
            match message {
                Some(Ok(Message::Binary(bytes))) => return Ok(bytes.to_vec()),
                Some(Ok(Message::Text(text))) => return Ok(text.as_bytes().to_vec()),
                Some(Ok(Message::Ping(_))) => {
                    self.socket.flush().await.map_err(|_| disconnected())?
                }
                Some(Ok(Message::Pong(_))) => {}
                _ => return Err(disconnected()),
            }
        }
    }

    pub async fn write(
        &mut self,
        binding: Binding,
        replay: &Replay,
        data: Vec<u8>,
    ) -> io::Result<()> {
        if self.binding != binding
            || binding.owner != Owner::User
            || !replay.synchronized()
            || replay.generation != binding.generation
            || data.is_empty()
            || data.len() > LIMIT
            || std::str::from_utf8(&data).is_err()
        {
            return Err(io::Error::other(
                "Terminal input is not available for this writer",
            ));
        }
        tokio::time::timeout(TIMEOUT, self.socket.send(Message::Binary(data.into())))
            .await
            .map_err(|_| disconnected())?
            .map_err(|_| disconnected())
    }
}

fn disconnected() -> io::Error {
    io::Error::other("Terminal disconnected")
}

pub struct Replay {
    generation: u64,
    offset: u64,
    started: bool,
    through: Option<u64>,
    chunk: Option<u64>,
    ended: bool,
}

impl Replay {
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            offset: 0,
            started: false,
            through: None,
            chunk: None,
            ended: false,
        }
    }
    pub fn reconnect(&mut self) {
        self.started = false;
        self.through = None;
        self.chunk = None;
    }
    pub fn synchronized(&self) -> bool {
        self.started && self.through.is_none() && self.chunk.is_none() && !self.ended
    }
    pub fn offset(&self) -> u64 {
        self.offset
    }
    pub fn ended(&self) -> bool {
        self.ended
    }

    pub fn frame<'a>(&mut self, bytes: &'a [u8]) -> io::Result<Option<&'a [u8]>> {
        let fail = || io::Error::other("Terminal output sequence is not contiguous");
        let (tag, body) = bytes.split_first().ok_or_else(fail)?;
        if self.ended || body.len() > LIMIT {
            return Err(fail());
        }
        if *tag == 1 {
            let end = self.chunk.take().ok_or_else(fail)?;
            if self.offset.checked_add(body.len() as u64) != Some(end) {
                return Err(fail());
            }
            self.offset = end;
            if self.through == Some(end) {
                self.through = None;
            }
            return Ok(Some(body));
        }
        if *tag != 0 {
            return Err(fail());
        }
        let control: Value = serde_json::from_slice(body).map_err(|_| fail())?;
        if control["generation"].as_u64() != Some(self.generation) || self.chunk.is_some() {
            return Err(fail());
        }
        match control["type"].as_str() {
            Some("end") if self.synchronized() => self.ended = true,
            Some(kind @ ("replay" | "chunk")) => {
                let start = control["startOffset"].as_u64().ok_or_else(fail)?;
                let end = control["endOffset"].as_u64().ok_or_else(fail)?;
                if start != self.offset || end < start {
                    return Err(fail());
                }
                if kind == "replay" {
                    if self.started || control["gap"] != false {
                        return Err(fail());
                    }
                    self.started = true;
                    self.through = (end != start).then_some(end);
                } else {
                    if !self.started
                        || end == start
                        || end - start > LIMIT as u64
                        || self.through.is_some_and(|target| end > target)
                    {
                        return Err(fail());
                    }
                    self.chunk = Some(end);
                }
            }
            _ => return Err(fail()),
        }
        Ok(None)
    }
}
