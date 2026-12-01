use crate::{
    terminal::{Frame, Ink, Key, Line, Terminal},
    wire::{self, field},
};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::Interval;
use ycoding_client::{
    Client, Location, Scope,
    terminal::{Binding, Control, Owner, Replay, Socket, Target, place},
};

fn invalid() -> io::Error {
    io::Error::other("Invalid terminal response")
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
    target: Target<'a>,
}

impl Attachment<'_> {
    async fn request(&self, operation: &str, request: Value) -> io::Result<Value> {
        wire::read(
            self.client,
            operation,
            Scope::Location(self.target.location.clone()),
            request,
        )
        .await
    }

    async fn info(&self, operation: &str, request: Value) -> io::Result<(Value, Binding)> {
        let result = self.request(operation, request).await?;
        let (info, binding) = self.target.info(&result)?;
        Ok((info.clone(), binding))
    }

    async fn connect(&self, binding: Binding, offset: u64) -> io::Result<Socket> {
        let token = self
            .request("pty.connectToken", self.target.ticket_request(binding))
            .await?;
        self.target
            .connect(self.client.origin(), &token, binding, offset)
            .await
    }

    async fn control(&self, binding: Binding, action: Control) -> io::Result<(Value, Binding)> {
        self.info("pty.control", self.target.control_request(binding, action))
            .await
    }

    async fn fit(
        &self,
        binding: Binding,
        (width, height): (usize, usize),
    ) -> io::Result<(Value, Binding)> {
        self.info(
            "pty.update",
            self.target.size_request(
                binding,
                height.saturating_sub(4).clamp(1, 200) as u16,
                width.clamp(1, 500) as u16,
            ),
        )
        .await
    }
}

fn input(key: Key, screen: &vt100::Screen) -> Option<Vec<u8>> {
    let key = key.semantic_newline();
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
        target: Target {
            location,
            session: owner,
            id,
        },
    };
    let (mut info, mut binding) = attach.info("pty.get", attach.target.info_request()).await?;
    let (rows, cols) = dimensions(&info)?;
    let mut emulator = vt100::Parser::new(rows, cols, 2000);
    let mut replay = Replay::new(binding.generation);
    let mut socket = Some(attach.connect(binding, 0).await?);
    let mut status = "Connecting".to_owned();
    let mut reconnect_at = None;
    loop {
        let control = socket.is_some() && replay.synchronized() && binding.owner == Owner::User;
        if term.paint_due() {
            draw(term, emulator.screen(), &info, &status, control)?;
        }
        tokio::select! {
            event=async {socket.as_mut().unwrap().next().await}, if socket.is_some()=>{
                let result=match event {
                    Ok(bytes)=>replay.frame(&bytes).map(|data| { if let Some(data) = data { emulator.process(data); } }),
                    Err(error)=>{reconnect_at=Some(tokio::time::Instant::now()+Duration::from_secs(1));Err(error)},
                };
                if let Err(error)=result {status=error.to_string();socket=None;}
                else if replay.ended() {status="Terminal ended".into();socket=None;}
                else if replay.synchronized() {status="Synchronized".into();}
            }
            event=term.event(ticks)=>{
                let event=event?;
                let size=term.size()?;
                let mut keys=event.keys;
                if event.tick && reconnect_at.is_some_and(|at|tokio::time::Instant::now()>=at) {
                    reconnect_at=None;
                    if socket.is_none() && !replay.ended() {keys.push(Key::Char('r'));}
                }
                for key in keys {
                    let control=socket.is_some() && replay.synchronized() && binding.owner == Owner::User;
                    let fit=matches!(key,Key::Click{row,col} if row+2==size.1 && col<20);
                    if control && fit {
                        match attach.fit(binding,size).await {
                            Ok((next, next_binding)) if next_binding == binding=>{let (rows,cols)=dimensions(&next)?;emulator.screen_mut().set_size(rows,cols);info=next;}
                            Ok(_)=>{socket=None;reconnect_at=Some(tokio::time::Instant::now());}
                            Err(error)=>status=error.to_string(),
                        }
                    } else if control && key!=Key::Ctrl(']') {
                        if let Some(bytes)=input(key,emulator.screen()) && !bytes.is_empty() && bytes.len()<=65536
                            && socket.as_mut().unwrap().write(binding,&replay,bytes).await.is_err() {
                            status="Terminal input delivery was not confirmed".into(); socket=None;
                            reconnect_at=Some(tokio::time::Instant::now()+Duration::from_secs(1));
                        }
                    } else if key==Key::Escape {
                        if binding.owner == Owner::User && !replay.ended() && let Err(error)=attach.control(binding,Control::Pause).await {status=error.to_string();continue;}
                        return Ok(());
                    } else if matches!(key,Key::Char('r'|'t'|'a')|Key::Ctrl(']')) {
                        let action=match key {
                            Key::Char('t') if replay.synchronized() && socket.is_some()=>Some(Control::Take),
                            Key::Char('a') if binding.owner == Owner::Paused && replay.synchronized() && socket.is_some()=>Some(Control::Agent),
                            Key::Ctrl(']') if control=>Some(Control::Pause),
                            Key::Char('r') if !replay.ended()=>None,
                            _=>continue,
                        };
                        socket=None;
                        let next=if let Some(action)=action {attach.control(binding,action).await} else {attach.info("pty.get",attach.target.info_request()).await};
                        match next {
                            Ok((next, next_binding)) if binding.generation==next_binding.generation=>{
                                let (rows,cols)=dimensions(&next)?;
                                emulator.screen_mut().set_size(rows,cols);
                                info=next; binding=next_binding; replay.reconnect();
                                match attach.connect(binding,replay.offset()).await {
                                    Ok(next)=>{socket=Some(next);status="Connecting".into();}
                                    Err(error)=>{status=error.to_string();reconnect_at=Some(tokio::time::Instant::now()+Duration::from_secs(1));},
                                }
                            }
                            Ok(_)=>{status="Terminal generation changed · close and reopen".into();}
                            Err(error)=>{status=error.to_string();reconnect_at=Some(tokio::time::Instant::now()+Duration::from_secs(1));}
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
        replay
            .frame(&frame(
                json!({"type":"replay","generation":9,"startOffset":0,"endOffset":end,"gap":false}),
            ))
            .unwrap();
        assert!(!replay.synchronized());
        replay
            .frame(&frame(
                json!({"type":"chunk","generation":9,"startOffset":0,"endOffset":end}),
            ))
            .unwrap();
        let mut bytes = vec![1];
        bytes.extend(text);
        emulator.process(replay.frame(&bytes).unwrap().unwrap());
        assert_eq!(emulator.screen().contents(), "Zbc");
        assert_eq!(
            emulator.screen().cell(0, 0).unwrap().fgcolor(),
            vt100::Color::Idx(2)
        );
        assert!(replay.synchronized());
        replay.reconnect();
        replay.frame(&frame(json!({"type":"replay","generation":9,"startOffset":end,"endOffset":end,"gap":false}))).unwrap();
        assert!(replay.synchronized());
        assert!(
            replay
                .frame(&frame(
                    json!({"type":"chunk","generation":10,"startOffset":end,"endOffset":end+1})
                ),)
                .is_err()
        );
    }

    #[test]
    fn inspector_refuses_gapped_replay_and_unframed_terminal_bytes() {
        let mut replay = Replay::new(1);
        assert!(
            replay
                .frame(&frame(
                    json!({"type":"replay","generation":1,"startOffset":7,"endOffset":9,"gap":true})
                ))
                .is_err()
        );
        assert!(replay.frame(&[1, 65]).is_err());
        assert!(!replay.synchronized());
    }
}
