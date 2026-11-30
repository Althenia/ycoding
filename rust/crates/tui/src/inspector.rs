use crate::{
    terminal::{Frame, Ink, Key, Line, Terminal},
    wire::{self, field},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::{
    net::TcpStream,
    time::{Interval, timeout},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};
use ycoding_client::{Client, Location, Scope};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn invalid() -> io::Error {
    io::Error::other("Invalid terminal response")
}
fn place(location: &Location) -> Value {
    let mut result = json!({"directory":location.directory});
    if let Some(workspace) = &location.workspace_id {
        result["workspace"] = json!(workspace);
    }
    result
}
pub(crate) async fn list(
    client: &Client,
    owner: &str,
    location: &Location,
) -> io::Result<Vec<Value>> {
    let result = wire::read(
        client,
        "pty.list",
        Scope::Location(location.clone()),
        json!({"query":{"sessionID":owner,"location":place(location)}}),
    )
    .await?;
    Ok(result["data"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter(|item| field(item, "sessionID") == Some(owner))
        .cloned()
        .collect())
}

struct Attachment<'a> {
    client: &'a Client,
    location: &'a Location,
    owner: &'a str,
    id: &'a str,
}

impl Attachment<'_> {
    async fn read(&self, operation: &str, mut request: Value) -> io::Result<Value> {
        request["params"] = json!({"ptyID":self.id});
        request["query"]["location"] = place(self.location);
        let mut reply = wire::read(
            self.client,
            operation,
            Scope::Location(self.location.clone()),
            request,
        )
        .await?;
        let data = reply["data"].take();
        if operation != "pty.connectToken"
            && (field(&data, "id") != Some(self.id)
                || field(&data, "sessionID") != Some(self.owner))
        {
            return Err(invalid());
        }
        Ok(data)
    }

    async fn info(&self) -> io::Result<Value> {
        self.read("pty.get", json!({"query":{"sessionID":self.owner}}))
            .await
    }

    async fn connect(&self, info: &Value, offset: u64) -> io::Result<Socket> {
        let generation = info["generation"].as_u64().ok_or_else(invalid)?;
        let control = info["control"]["owner"] == "user";
        let access = if control { "control" } else { "inspect" };
        let mut payload = json!({"sessionID":self.owner,"generation":generation,"access":access});
        if control {
            payload["expectedFence"] = info["control"]["fence"].clone();
        }
        let token = self
            .read(
                "pty.connectToken",
                json!({"headers":{"x_ycoding_ticket":"1"},"payload":payload}),
            )
            .await?;
        if token["generation"] != info["generation"]
            || token["access"] != access
            || control && token["fence"] != info["control"]["fence"]
        {
            return Err(invalid());
        }
        let mut url = self.client.origin().clone();
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|_| invalid())?;
        url.path_segments_mut()
            .map_err(|_| invalid())?
            .clear()
            .extend(["api", "pty", self.id, "connect"]);
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("location[directory]", &self.location.directory);
            if let Some(ws) = &self.location.workspace_id {
                query.append_pair("location[workspace]", ws);
            }
            query
                .append_pair("sessionID", self.owner)
                .append_pair("generation", &generation.to_string())
                .append_pair("access", access)
                .append_pair("offset", &offset.to_string());
            if control {
                query.append_pair(
                    "fence",
                    &info["control"]["fence"]
                        .as_u64()
                        .ok_or_else(invalid)?
                        .to_string(),
                );
            }
            query.append_pair("ticket", field(&token, "ticket").ok_or_else(invalid)?);
        }
        timeout(
            wire::READ_TIMEOUT,
            tokio_tungstenite::connect_async(url.as_str()),
        )
        .await
        .map_err(|_| io::Error::other("Terminal attachment timed out"))?
        .map(|(socket, _)| socket)
        .map_err(|_| io::Error::other("Terminal attachment unavailable"))
    }

    async fn control(&self, info: &Value, action: &str) -> io::Result<Value> {
        self.read("pty.control",json!({"payload":{"sessionID":self.owner,"generation":info["generation"],"expectedFence":info["control"]["fence"],"action":action}})).await
    }

    async fn fit(&self, info: &Value, (width, height): (usize, usize)) -> io::Result<Value> {
        self.read("pty.update",json!({"payload":{"sessionID":self.owner,"generation":info["generation"],"expectedFence":info["control"]["fence"],"actor":"user","size":{"rows":height.saturating_sub(4).clamp(1,200),"cols":width.clamp(1,500)}}})).await
    }
}

struct Replay {
    generation: u64,
    offset: u64,
    started: bool,
    through: Option<u64>,
    chunk: Option<u64>,
    ended: bool,
}

impl Replay {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            offset: 0,
            started: false,
            through: None,
            chunk: None,
            ended: false,
        }
    }
    fn reconnect(&mut self) {
        self.started = false;
        self.through = None;
        self.chunk = None;
    }
    fn synchronized(&self) -> bool {
        self.started && self.through.is_none() && !self.ended
    }
    fn frame(&mut self, bytes: &[u8], emulator: &mut vt100::Parser) -> io::Result<()> {
        let fail = || io::Error::other("Terminal output sequence is not contiguous");
        let (tag, body) = bytes.split_first().ok_or_else(fail)?;
        if self.ended {
            return Err(fail());
        }
        if *tag == 1 {
            let end = self.chunk.take().ok_or_else(fail)?;
            if self.offset.checked_add(body.len() as u64) != Some(end) {
                return Err(fail());
            }
            emulator.process(body);
            self.offset = end;
            if self.through == Some(end) {
                self.through = None;
            }
            return Ok(());
        }
        if *tag != 0 {
            return Err(fail());
        }
        let control: Value = serde_json::from_slice(body).map_err(|_| fail())?;
        if control["generation"].as_u64() != Some(self.generation) || self.chunk.is_some() {
            return Err(fail());
        }
        match field(&control, "type") {
            Some("end") => self.ended = true,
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
                        || end - start > 65536
                        || self.through.is_some_and(|target| end > target)
                    {
                        return Err(fail());
                    }
                    self.chunk = Some(end);
                }
            }
            _ => return Err(fail()),
        }
        Ok(())
    }
}

fn input(key: Key, screen: &vt100::Screen) -> Option<Vec<u8>> {
    let (normal, application) = match key {
        Key::Up => ("A", "A"),
        Key::Down => ("B", "B"),
        Key::Left => ("D", "D"),
        Key::Right => ("C", "C"),
        Key::Home => ("H", "H"),
        Key::End => ("F", "F"),
        Key::Paste(s) => {
            return Some(if screen.bracketed_paste() {
                format!("\x1b[200~{s}\x1b[201~").into_bytes()
            } else {
                s.into_bytes()
            });
        }
        Key::Char(c) => return Some(c.to_string().into_bytes()),
        Key::Ctrl(c) if c.is_ascii_lowercase() => return Some(vec![c as u8 - b'a' + 1]),
        key => {
            return Some(
                match key {
                    Key::Enter => b"\r".as_slice(),
                    Key::Newline => b"\n",
                    Key::Tab => b"\t",
                    Key::Escape => b"\x1b",
                    Key::Backspace => b"\x7f",
                    Key::Delete => b"\x1b[3~",
                    Key::PageUp => b"\x1b[5~",
                    Key::PageDown => b"\x1b[6~",
                    _ => return None,
                }
                .into(),
            );
        }
    };
    Some(
        if screen.application_cursor() {
            format!("\x1bO{application}")
        } else {
            format!("\x1b[{normal}")
        }
        .into_bytes(),
    )
}

fn dimensions(info: &Value) -> io::Result<(u16, u16)> {
    let rows = info["size"]["rows"]
        .as_u64()
        .filter(|n| (1..=200).contains(n))
        .ok_or_else(invalid)?;
    let cols = info["size"]["cols"]
        .as_u64()
        .filter(|n| (1..=500).contains(n))
        .ok_or_else(invalid)?;
    Ok((rows as u16, cols as u16))
}

fn screen_line(screen: &vt100::Screen, row: u16, width: u16) -> Line {
    use crossterm::style::{Attribute, Color, ContentStyle};
    let color = |value| match value {
        vt100::Color::Default => None,
        vt100::Color::Idx(n) => Some(Color::AnsiValue(n)),
        vt100::Color::Rgb(r, g, b) => Some(Color::Rgb { r, g, b }),
    };
    let mut line = Line::new("", Ink::Normal);
    for col in 0..width {
        let Some(cell) = screen.cell(row, col) else {
            break;
        };
        if cell.is_wide_continuation() {
            continue;
        }
        let mut style = ContentStyle {
            foreground_color: color(cell.fgcolor()),
            background_color: color(cell.bgcolor()),
            ..Default::default()
        };
        for (enabled, attr) in [
            (cell.bold(), Attribute::Bold),
            (cell.dim(), Attribute::Dim),
            (cell.italic(), Attribute::Italic),
            (cell.underline(), Attribute::Underlined),
            (cell.inverse(), Attribute::Reverse),
        ] {
            if enabled {
                style.attributes.set(attr);
            }
        }
        let value = if cell.is_wide() && col + 1 >= width {
            " "
        } else if cell.has_contents() {
            cell.contents()
        } else {
            " "
        };
        if let Some((previous, text)) = line.spans.last_mut()
            && *previous == style
        {
            text.push_str(value);
        } else {
            line.spans.push((style, value.into()));
        }
    }
    line
}

fn draw(
    term: &mut Terminal,
    screen: &vt100::Screen,
    info: &Value,
    status: &str,
    control: bool,
) -> io::Result<()> {
    let (width, height) = term.size()?;
    let owner = field(&info["control"], "owner").unwrap_or("unknown");
    let mut lines = vec![
        Line::new(
            format!(
                "{} · {} · {} · {}×{} · {}",
                field(info, "title").unwrap_or_default(),
                field(info, "sessionID").unwrap_or_default(),
                field(info, "status").unwrap_or_default(),
                info["size"]["cols"],
                info["size"]["rows"],
                if owner == "user" { "You" } else { owner }
            ),
            Ink::Chrome,
        ),
        Line::new(status, Ink::Subdued),
    ];
    let body = height.saturating_sub(4);
    let (rows, cols) = screen.size();
    lines.extend(
        (0..rows.min(body.min(u16::MAX as usize) as u16))
            .map(|row| screen_line(screen, row, cols.min(width.min(500) as u16))),
    );
    lines.resize_with(height.saturating_sub(2), || Line::new("", Ink::Normal));
    let footer = if control {
        "Ctrl+] return control · click Fit to resize"
    } else {
        "t take control · a resume agent · r reconnect · Esc close"
    };
    lines.push(Line::new(
        if control { "Fit terminal to pane" } else { "" },
        Ink::Primary,
    ));
    lines.push(Line::new(footer, Ink::Subdued));
    lines.truncate(height);
    let (row, col) = screen.cursor_position();
    let cursor =
        (control && !screen.hide_cursor() && usize::from(row) < body && usize::from(col) < width)
            .then_some((col, row + 2));
    term.draw(Frame {
        width,
        lines,
        cursor,
    })
}

pub(crate) async fn run(
    term: &mut Terminal,
    ticks: &mut Interval,
    client: &Client,
    location: &Location,
    owner: &str,
    id: &str,
) -> io::Result<()> {
    let attach = Attachment {
        client,
        location,
        owner,
        id,
    };
    let mut info = attach.info().await?;
    let (rows, cols) = dimensions(&info)?;
    let mut emulator = vt100::Parser::new(rows, cols, 2000);
    let mut replay = Replay::new(info["generation"].as_u64().ok_or_else(invalid)?);
    let mut socket = Some(attach.connect(&info, 0).await?);
    let mut status = "Connecting".to_owned();
    let mut reconnect_at = None;
    loop {
        let control =
            socket.is_some() && replay.synchronized() && info["control"]["owner"] == "user";
        draw(term, emulator.screen(), &info, &status, control)?;
        tokio::select! {
            event=async {socket.as_mut().unwrap().next().await}, if socket.is_some()=>{
                let result=match event {
                    Some(Ok(Message::Binary(bytes)))=>replay.frame(&bytes,&mut emulator),
                    Some(Ok(Message::Text(text)))=>replay.frame(text.as_bytes(),&mut emulator),
                    Some(Ok(Message::Ping(_)|Message::Pong(_)))=>continue,
                    _=>{reconnect_at=Some(tokio::time::Instant::now()+Duration::from_secs(1));Err(io::Error::other("Terminal disconnected"))},
                };
                if let Err(error)=result {status=error.to_string();socket=None;}
                else if replay.ended {status="Terminal ended".into();socket=None;}
                else if replay.synchronized() {status="Synchronized".into();}
            }
            _=ticks.tick()=>{
                let size=term.size()?;
                let mut keys=term.keys()?;
                if reconnect_at.is_some_and(|at|tokio::time::Instant::now()>=at) {
                    reconnect_at=None;
                    if socket.is_none() && !replay.ended {keys.push(Key::Char('r'));}
                }
                for key in keys {
                    let control=socket.is_some() && replay.synchronized() && info["control"]["owner"]=="user";
                    let fit=matches!(key,Key::Click{row,col} if row+2==size.1 && col<20);
                    if control && fit {
                        match attach.fit(&info,size).await {
                            Ok(next)=>{let (rows,cols)=dimensions(&next)?;emulator.screen_mut().set_size(rows,cols);info=next;}
                            Err(error)=>status=error.to_string(),
                        }
                    } else if control && key!=Key::Ctrl(']') {
                        if let Some(bytes)=input(key,emulator.screen()) && !bytes.is_empty() && bytes.len()<=65536
                            && socket.as_mut().unwrap().send(Message::Binary(bytes.into())).await.is_err() {
                            status="Terminal disconnected".into(); socket=None;
                        }
                    } else if key==Key::Escape {
                        if info["control"]["owner"]=="user" && !replay.ended && let Err(error)=attach.control(&info,"pause").await {status=error.to_string();continue;}
                        return Ok(());
                    } else if matches!(key,Key::Char('r'|'t'|'a')|Key::Ctrl(']')) {
                        let action=match key {
                            Key::Char('t') if replay.synchronized() && socket.is_some()=>Some("take"),
                            Key::Char('a') if info["control"]["owner"]=="paused"=>Some("agent"),
                            Key::Ctrl(']') if control=>Some("pause"),
                            Key::Char('r')=>None,
                            _=>continue,
                        };
                        let next=if let Some(action)=action {attach.control(&info,action).await} else {attach.info().await};
                        match next {
                            Ok(next) if info["generation"]==next["generation"]=>{
                                info=next; replay.reconnect();socket=None;
                                match attach.connect(&info,replay.offset).await {
                                    Ok(next)=>{socket=Some(next);status="Connecting".into();}
                                    Err(error)=>{status=error.to_string();reconnect_at=Some(tokio::time::Instant::now()+Duration::from_secs(1));},
                                }
                            }
                            Ok(_)=>{socket=None;status="Terminal generation changed · close and reopen".into();}
                            Err(error)=>status=error.to_string(),
                        }
                    } else if let Key::Wheel{up,..}=key {
                        let pos=emulator.screen().scrollback();
                        emulator.screen_mut().set_scrollback(if up {pos.saturating_add(3)}else{pos.saturating_sub(3)});
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ctrl: Value) -> Vec<u8> {
        let mut bytes = vec![0];
        bytes.extend(serde_json::to_vec(&ctrl).unwrap());
        bytes
    }

    #[test]
    fn ordered_replay_preserves_emulator_cells_and_reconnect_offset() {
        let mut emulator = vt100::Parser::new(4, 12, 100);
        let mut replay = Replay::new(9);
        let text = b"abc\r\x1b[32mZ";
        let end = text.len() as u64;
        replay.frame(&frame(json!({"type":"replay","generation":9,"startOffset":0,"endOffset":end,"gap":false})),&mut emulator).unwrap();
        assert!(!replay.synchronized());
        replay
            .frame(
                &frame(json!({"type":"chunk","generation":9,"startOffset":0,"endOffset":end})),
                &mut emulator,
            )
            .unwrap();
        let mut bytes = vec![1];
        bytes.extend(text);
        replay.frame(&bytes, &mut emulator).unwrap();
        assert_eq!(emulator.screen().contents(), "Zbc");
        assert_eq!(
            emulator.screen().cell(0, 0).unwrap().fgcolor(),
            vt100::Color::Idx(2)
        );
        assert!(replay.synchronized());
        replay.reconnect();
        replay.frame(&frame(json!({"type":"replay","generation":9,"startOffset":end,"endOffset":end,"gap":false})),&mut emulator).unwrap();
        assert!(replay.synchronized());
        assert!(
            replay
                .frame(
                    &frame(
                        json!({"type":"chunk","generation":10,"startOffset":end,"endOffset":end+1})
                    ),
                    &mut emulator
                )
                .is_err()
        );
    }

    #[test]
    fn inspector_refuses_gapped_replay_and_unframed_terminal_bytes() {
        let mut emulator = vt100::Parser::new(2, 12, 0);
        let mut replay = Replay::new(1);
        assert!(replay.frame(&frame(json!({"type":"replay","generation":1,"startOffset":7,"endOffset":9,"gap":true})),&mut emulator).is_err());
        assert!(replay.frame(&[1, 65], &mut emulator).is_err());
        assert_eq!(emulator.screen().contents(), "");
        assert!(!replay.synchronized());
    }
}
