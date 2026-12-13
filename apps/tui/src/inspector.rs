use crate::{
    terminal::{Frame, Ink, Key, Line},
    text_selection::Selection,
    ui::Terminal,
    wire::{self, field},
};
use futures_util::{FutureExt as _, select};
use serde_json::{Value, json};
use std::{
    io,
    time::{Duration, Instant},
};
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

enum PtyLifecycle {
    Refresh,
    Updated(Value, Binding),
    Exited,
    Deleted,
}

fn lifecycle(event: &Value, target: &Target<'_>, epoch: &str) -> Option<PtyLifecycle> {
    if field(event, "kind") == Some("INDEX_NOTICE_PTY_CHANGED") && event.get("data").is_none() {
        if field(event, "request_id") != Some(target.id) {
            return None;
        }
        if let Some(directory) = field(event, "directory")
            && (directory != target.location.directory.as_str()
                || field(event, "workspace_id") != target.location.workspace_id.as_deref())
        {
            return None;
        }
        if let Some(session_id) = field(event, "session_id")
            && session_id != target.session
        {
            return None;
        }
        return match field(event, "event_type") {
            Some("pty.updated") => Some(PtyLifecycle::Refresh),
            Some("pty.exited") => Some(PtyLifecycle::Exited),
            Some("pty.deleted") => Some(PtyLifecycle::Deleted),
            _ => None,
        };
    }
    let location = &event["location"];
    if field(event, "sourceEpoch") != Some(epoch)
        || field(location, "directory") != Some(target.location.directory.as_str())
        || field(location, "workspaceID") != target.location.workspace_id.as_deref()
    {
        return None;
    }
    let data = &event["data"];
    match field(event, "type") {
        Some("pty.updated") => {
            let response = json!({"location":location,"data":data["info"]});
            let (info, binding) = target.info(&response).ok()?;
            Some(PtyLifecycle::Updated(info.clone(), binding))
        }
        Some("pty.exited") if field(data, "id") == Some(target.id) => Some(PtyLifecycle::Exited),
        Some("pty.deleted") if field(data, "id") == Some(target.id) => Some(PtyLifecycle::Deleted),
        _ => None,
    }
}

fn accepts_update(previous: Binding, next: Binding) -> bool {
    next.generation == previous.generation && (next.fence > previous.fence || next == previous)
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
        Key::CtrlCPress => return Some(vec![3]),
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
    use crate::style::{Attribute, Color, ContentStyle};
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InspectorAction {
    Take,
    Return,
    Resume,
    Fit,
    Copy,
    Close,
}

fn actions(owner: Owner, ready: bool, copy: bool) -> Vec<(InspectorAction, &'static str)> {
    use InspectorAction::*;
    let mut actions = match (owner, ready) {
        (Owner::User, true) => vec![(Return, "Return control"), (Fit, "Fit terminal to pane")],
        (Owner::Agent, true) => vec![(Take, "Take control")],
        (Owner::Paused, true) => vec![(Take, "Take control"), (Resume, "Resume agent")],
        (_, false) => Vec::new(),
    };
    if copy {
        actions.push((Copy, "Copy selection"));
    }
    actions.push((Close, "Close view"));
    actions
}

fn action_at(owner: Owner, ready: bool, copy: bool, column: usize) -> Option<InspectorAction> {
    let mut start = 0;
    for (action, label) in actions(owner, ready, copy) {
        let end = start + label.len();
        if (start..end).contains(&column) {
            return Some(action);
        }
        start = end + 3;
    }
    None
}

fn action_row(owner: Owner, ready: bool, copy: bool) -> Line {
    Line::new(
        actions(owner, ready, copy)
            .into_iter()
            .map(|(_, label)| label)
            .collect::<Vec<_>>()
            .join(" · "),
        Ink::Primary,
    )
}

#[derive(Default)]
struct OutputSelection {
    selected: Option<Selection>,
    pressed: bool,
}

impl OutputSelection {
    fn mouse(&mut self, key: &Key, frame: &Frame, rows: usize, cols: usize) -> bool {
        if rows == 0 || cols == 0 {
            return false;
        }
        match *key {
            Key::MouseDown { row, col } if (2..2 + rows).contains(&row) && col < cols => {
                self.selected = Some(Selection::new(frame.clone(), row, col, false));
                self.pressed = true;
                true
            }
            Key::MouseDrag { row, col } | Key::Click { row, col } if self.pressed => {
                if let Some(selected) = &mut self.selected {
                    selected.update(row.clamp(2, rows + 1), col.min(cols - 1));
                }
                if matches!(key, Key::Click { .. }) {
                    self.pressed = false;
                    if self
                        .selected
                        .as_ref()
                        .is_some_and(|selected| !selected.dragging)
                    {
                        self.selected = None;
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn text(&self) -> Option<String> {
        let selected = self
            .selected
            .as_ref()
            .filter(|selection| selection.dragging)?;
        let text = selected.text();
        (!text.is_empty()).then_some(text)
    }

    fn refresh_frame(&mut self, frame: &Frame) {
        if let Some(selected) = &mut self.selected {
            selected.refresh_frame(frame);
        }
    }

    fn highlight(&self, frame: &mut Frame) {
        if let Some(selected) = &self.selected {
            selected.highlight(frame);
        }
    }
}

fn frame(
    size: (usize, usize),
    screen: &vt100::Screen,
    info: &Value,
    status: &str,
    owner_state: Owner,
    ready: bool,
    retry_unavailable: bool,
) -> Frame {
    let (width, height) = size;
    let control = ready && owner_state == Owner::User;
    let owner = field(&info["control"], "owner").unwrap_or("unknown");
    let mut lines = vec![
        Line::new(
            if info.is_null() {
                "Terminal unavailable".into()
            } else {
                format!(
                    "{} · {} · {} · {}×{} · {}",
                    field(info, "title").unwrap_or_default(),
                    field(info, "sessionID").unwrap_or_default(),
                    field(info, "status").unwrap_or_default(),
                    info["size"]["cols"],
                    info["size"]["rows"],
                    if owner == "user" { "You" } else { owner }
                )
            },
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
        "Ctrl+] return control"
    } else if ready && owner_state == Owner::Paused {
        "t take control · a resume agent · r reconnect · Esc close"
    } else if ready {
        "t take control · r reconnect · Esc close"
    } else if retry_unavailable {
        "Esc close"
    } else {
        "r reconnect · Esc close"
    };
    lines.push(action_row(owner_state, ready, false));
    lines.push(Line::new(footer, Ink::Subdued));
    lines.truncate(height);
    let (row, col) = screen.cursor_position();
    let cursor =
        (control && !screen.hide_cursor() && usize::from(row) < body && usize::from(col) < width)
            .then_some((col, row + 2));
    Frame {
        width,
        lines,
        cursor,
    }
}

fn metadata_footer(loading: bool) -> &'static str {
    if loading {
        "Esc Close view"
    } else {
        "r Retry · Esc Close view"
    }
}

fn metadata_key(key: Key, (width, height): (usize, usize), loading: bool) -> Key {
    let Key::Click { row, col } = key else {
        return key;
    };
    let footer = metadata_footer(loading);
    let left = width.saturating_sub(crate::terminal::cell_width(footer)) / 2;
    if row == height.saturating_sub(3) / 2 + 2 {
        let close = left
            + if loading {
                0
            } else {
                crate::terminal::cell_width("r Retry · ")
            };
        if (close..left + crate::terminal::cell_width(footer)).contains(&col) {
            return Key::Escape;
        }
        if !loading && (left..left + crate::terminal::cell_width("r Retry")).contains(&col) {
            return Key::Char('r');
        }
    }
    key
}

fn metadata_frame((width, height): (usize, usize), loading: bool) -> Frame {
    let mut lines = (0..height)
        .map(|_| Line::new("", Ink::Normal))
        .collect::<Vec<_>>();
    let top = height.saturating_sub(3) / 2;
    for (offset, text) in [
        if loading {
            "Loading Session terminal…"
        } else {
            "Unable to load Session terminal"
        },
        "",
        metadata_footer(loading),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(line) = lines.get_mut(top + offset) {
            let left = width.saturating_sub(crate::terminal::cell_width(text)) / 2;
            *line = Line::new(format!("{}{text}", " ".repeat(left)), Ink::Subdued);
        }
    }
    Frame {
        width,
        lines,
        cursor: None,
    }
}

async fn load_metadata(
    term: &mut Terminal,
    attach: &Attachment<'_>,
) -> io::Result<Option<(Value, Binding)>> {
    let read = || Box::pin(attach.info("pty.get", attach.target.info_request()));
    let mut pending = Some(read());
    let mut painted = None;
    term.request_paint(Instant::now());
    loop {
        if term.paint_due() {
            let size = term.size()?;
            let loading = pending.is_some();
            term.draw(metadata_frame(size, loading))?;
            painted = Some((size, loading));
        }
        select! {
            result = async {
                match pending.as_mut() {
                    Some(fut) => fut.await,
                    None => std::future::pending().await,
                }
            }.fuse() => {
                pending = None;
                term.request_paint(Instant::now());
                if let Ok((info, binding)) = result
                    && dimensions(&info).is_ok()
                {
                    return Ok(Some((info, binding)));
                }
            }
            event = term.event(None).fuse() => {
                let size = term.size()?;
                for key in event?.keys {
                    let key = key.into_key();
                    let loading = pending.is_some();
                    if matches!(key, Key::Click { .. }) && painted != Some((size, loading)) {
                        continue;
                    }
                    match metadata_key(key, size, loading) {
                        Key::Escape => return Ok(None),
                        Key::Char('r') if pending.is_none() => pending = Some(read()),
                        _ => {}
                    }
                }
            }
        }
    }
}

fn connection_result<T>(result: io::Result<T>) -> (Option<T>, &'static str) {
    match result {
        Ok(socket) => (Some(socket), "Connecting"),
        Err(_) => (None, "Unable to connect to terminal"),
    }
}

#[derive(Default)]
enum Retry {
    #[default]
    Idle,
    Scheduled(Instant),
    OutputLost,
}

impl Retry {
    fn can_reconnect(&self, ended: bool) -> bool {
        !ended && !matches!(self, Self::OutputLost)
    }

    fn schedule(&mut self, delay: Duration) {
        if self.can_reconnect(false) {
            *self = Self::Scheduled(Instant::now() + delay);
        }
    }

    fn clear(&mut self) {
        if matches!(self, Self::Scheduled(_)) {
            *self = Self::Idle;
        }
    }

    fn due(&self) -> bool {
        matches!(self, Self::Scheduled(at) if Instant::now() >= *at)
    }

    fn apply_output(
        &mut self,
        replay: &mut Replay,
        emulator: &mut vt100::Parser,
        bytes: &[u8],
    ) -> io::Result<()> {
        match replay.frame(bytes) {
            Ok(data) => {
                if let Some(data) = data {
                    emulator.process(data);
                }
                Ok(())
            }
            Err(error) => {
                *self = Self::OutputLost;
                Err(error)
            }
        }
    }
}

pub(crate) async fn run(
    term: &mut Terminal,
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
    let mut events = crate::projects::subscribe(client).await;
    let Some((mut info, mut binding)) = load_metadata(term, &attach).await? else {
        return Ok(());
    };
    let (rows, cols) = dimensions(&info)?;
    let mut emulator = vt100::Parser::new(rows, cols, 2000);
    let mut replay = Replay::new(binding.generation);
    let mut socket: Option<Socket> = None;
    let mut connecting = Some(Box::pin(attach.connect(binding, 0)));
    let mut status = "Connecting".to_owned();
    let mut retry = Retry::default();
    let mut exited = field(&info, "status") == Some("exited");
    let mut unavailable = false;
    let read_info = || Box::pin(attach.info("pty.get", attach.target.info_request()));
    let mut exit_read = None;
    let mut refresh_read = None;
    let mut painted_controls = None;
    let mut painted_output = None;
    let mut selection = OutputSelection::default();
    let mut copy_toast = None;
    term.request_paint(Instant::now());
    loop {
        if term.paint_due() {
            let size = term.size()?;
            let ready = socket.is_some() && replay.synchronized() && !exited && !unavailable;
            let mut next = frame(
                size,
                emulator.screen(),
                &info,
                &status,
                binding.owner,
                ready,
                !retry.can_reconnect(replay.ended() || exited || unavailable),
            );
            selection.refresh_frame(&next);
            let copy = selection.text().is_some();
            if size.1 >= 2
                && let Some(row) = next.lines.get_mut(size.1 - 2)
            {
                *row = action_row(binding.owner, ready, copy);
            }
            painted_output = Some(next.clone());
            selection.highlight(&mut next);
            crate::actions::present_toast(copy_toast.as_ref(), &mut next, size);
            term.draw(next)?;
            if let Some(toast) = &copy_toast {
                if toast.until > Instant::now() {
                    term.request_paint(toast.until);
                } else {
                    copy_toast = None;
                }
            }
            painted_controls = Some((size, binding, ready, copy));
        }
        let retry_at = match retry {
            Retry::Scheduled(at) => Some(at),
            _ => None,
        };
        select! {
            incoming = async {
                match events.as_mut() {
                    Some(events) => events.next().await,
                    None => std::future::pending().await,
                }
            }.fuse() => {
                let event = match incoming {
                    Ok(Some(event)) => wire::decode(event).ok(),
                    Err(error)
                        if matches!(error, ycoding_client::Error::ResyncRequired(_))
                            && !error.source_changed() =>
                    {
                        events = crate::projects::subscribe(client).await;
                        if !exited && !unavailable && refresh_read.is_none() {
                            refresh_read = Some(read_info());
                        }
                        None
                    }
                    _ => { events = None; None }
                };
                let Some(live) = event.as_ref().and_then(|event| lifecycle(event, &attach.target, client.source_epoch())) else {
                    continue;
                };
                term.request_paint(Instant::now());
                match live {
                    PtyLifecycle::Refresh if !exited && !unavailable && refresh_read.is_none() => {
                        refresh_read = Some(read_info());
                    }
                    PtyLifecycle::Updated(next, next_binding)
                        if !exited && !unavailable && accepts_update(binding, next_binding) =>
                    {
                        let Ok(next_size) = dimensions(&next) else { continue; };
                        if emulator.screen().size() != next_size {
                            emulator.screen_mut().set_size(next_size.0, next_size.1);
                            selection = OutputSelection::default();
                            painted_output = None;
                        }
                        if binding != next_binding {
                            socket = None;
                            connecting = None;
                            if retry.can_reconnect(false) {
                                retry.schedule(Duration::ZERO);
                                status = "Terminal control changed · reconnecting".into();
                            }
                        }
                        binding = next_binding;
                        info = next;
                    }
                    PtyLifecycle::Exited if !exited && !unavailable => {
                        exited = true;
                        retry.clear();
                        refresh_read = None;
                        status = "Terminal exited".into();
                        exit_read = Some(Box::pin(attach.info("pty.get", attach.target.info_request())));
                    }
                    PtyLifecycle::Deleted if !unavailable => {
                        unavailable = true;
                        socket = None;
                        connecting = None;
                        exit_read = None;
                        refresh_read = None;
                        retry.clear();
                        info = Value::Null;
                        let (rows, cols) = emulator.screen().size();
                        emulator = vt100::Parser::new(rows, cols, 2000);
                        selection = OutputSelection::default();
                        painted_output = None;
                        status = "Terminal is no longer available".into();
                    }
                    _ => {}
                }
            }
            refreshed = async {
                match refresh_read.as_mut() {
                    Some(fut) => fut.await,
                    None => std::future::pending().await,
                }
            }.fuse() => {
                refresh_read = None;
                if let Ok((next, next_binding)) = refreshed
                    && !exited
                    && !unavailable
                    && accepts_update(binding, next_binding)
                    && let Ok(next_size) = dimensions(&next)
                {
                    term.request_paint(Instant::now());
                    if emulator.screen().size() != next_size {
                        emulator.screen_mut().set_size(next_size.0, next_size.1);
                        selection = OutputSelection::default();
                        painted_output = None;
                    }
                    if binding != next_binding {
                        socket = None;
                        connecting = None;
                        if retry.can_reconnect(false) {
                            retry.schedule(Duration::ZERO);
                            status = "Terminal control changed · reconnecting".into();
                        }
                    }
                    binding = next_binding;
                    info = next;
                }
            }
            refreshed = async {
                match exit_read.as_mut() {
                    Some(fut) => fut.await,
                    None => std::future::pending().await,
                }
            }.fuse() => {
                exit_read = None;
                if let Ok((next, next_binding)) = refreshed
                    && next_binding.generation == binding.generation
                    && field(&next, "status") == Some("exited")
                {
                    term.request_paint(Instant::now());
                    info = next;
                }
            }
            opened = async {
                match connecting.as_mut() {
                    Some(fut) => fut.await,
                    None => std::future::pending().await,
                }
            }.fuse() => {
                connecting = None;
                let (next, label) = connection_result(opened);
                term.request_paint(Instant::now());
                socket = next;
                status = label.into();
                if socket.is_none() && !exited && !unavailable {
                    retry.schedule(Duration::from_secs(1));
                }
            }
            event = async {
                match socket.as_mut() {
                    Some(socket) => socket.next().await,
                    None => std::future::pending().await,
                }
            }.fuse() => {
                term.coalesce();
                let result=match event {
                    Ok(bytes)=>retry.apply_output(&mut replay, &mut emulator, &bytes),
                    Err(_)=>{retry.schedule(Duration::from_secs(1));Err(io::Error::other("Unable to connect to terminal"))},
                };
                if let Err(error)=result {
                    status=if matches!(retry, Retry::OutputLost) && !exited {
                        format!("{error} · close and reopen")
                    } else {
                        error.to_string()
                    };
                    socket=None;
                }
                else if replay.ended() {status="Terminal ended".into();socket=None;}
                else if replay.synchronized() && !exited {status="Synchronized".into();}
            }
            event = term.event(retry_at).fuse() => {
                let event=event?;
                let size=term.size()?;
                if painted_controls.is_some_and(|(painted_size, _, _, _)| painted_size != size) {
                    selection = OutputSelection::default();
                    painted_output = None;
                }
                let mut keys=event.keys;
                if event.tick && retry.due() {
                    term.request_paint(Instant::now());
                    retry.clear();
                    if socket.is_none() && connecting.is_none() && !replay.ended() && !exited && !unavailable {keys.push(Key::Char('r'));}
                }
                for key in keys {
                    let key = key.into_key();
                    let ready = socket.is_some() && replay.synchronized() && !exited && !unavailable;
                    let control = ready && binding.owner == Owner::User;
                    let (screen_rows, screen_cols) = emulator.screen().size();
                    let rows = usize::from(screen_rows).min(size.1.saturating_sub(4));
                    let cols = usize::from(screen_cols).min(size.0).min(500);
                    if let Some(painted) = &painted_output
                        && selection.mouse(&key, painted, rows, cols) {
                        continue;
                    }
                    let copy = selection.text();
                    let action = match key {
                        Key::Click { row, col }
                            if row + 2 == size.1
                                && painted_controls == Some((size, binding, ready, copy.is_some())) =>
                            action_at(binding.owner, ready, copy.is_some(), col),
                        _ => None,
                    };
                    if (action == Some(InspectorAction::Copy)
                        || crate::session::selection_copy_key(&key, cfg!(target_os = "macos")))
                        && let Some(text) = copy {
                        copy_toast = Some(crate::actions::clipboard_feedback(
                            term.copy(&text), Some("Terminal selection copied"),
                            Some("Unable to copy terminal selection"),
                        ));
                        continue;
                    }
                    if action == Some(InspectorAction::Close) || (!control && key == Key::Escape) {
                        if binding.owner == Owner::User && !replay.ended() && !exited && !unavailable
                            && let Err(error)=attach.control(binding,Control::Pause).await {
                            status = error.to_string();
                            continue;
                        }
                        return Ok(());
                    }
                    let key = match action {
                        Some(InspectorAction::Take) => Key::Char('t'),
                        Some(InspectorAction::Return) => Key::Ctrl(']'),
                        Some(InspectorAction::Resume) => Key::Char('a'),
                        _ => key,
                    };
                    let fit = action == Some(InspectorAction::Fit);
                    if control && fit {
                        match attach.fit(binding,size).await {
                            Ok((next, next_binding)) if next_binding == binding=>{
                                let (rows,cols)=dimensions(&next)?;
                                emulator.screen_mut().set_size(rows,cols);
                                selection = OutputSelection::default();
                                painted_output = None;
                                info=next;
                            }
                            Ok(_)=>{socket=None;retry.schedule(Duration::ZERO);}
                            Err(error)=>status=error.to_string(),
                        }
                    } else if control && key!=Key::Ctrl(']') {
                        if let Some(bytes)=input(key,emulator.screen()) && !bytes.is_empty() && bytes.len()<=65536
                            && socket.as_mut().unwrap().write(binding,&replay,bytes).await.is_err() {
                            status="Terminal input delivery was not confirmed".into(); socket=None;
                            retry.schedule(Duration::from_secs(1));
                        }
                    } else if matches!(key,Key::Char('r'|'t'|'a')|Key::Ctrl(']')) {
                        let action=match key {
                            Key::Char('t') if ready=>Some(Control::Take),
                            Key::Char('a') if binding.owner == Owner::Paused && ready=>Some(Control::Agent),
                            Key::Ctrl(']') if control=>Some(Control::Pause),
                            Key::Char('r') if connecting.is_none() && retry.can_reconnect(replay.ended() || exited || unavailable)=>None,
                            _=>continue,
                        };
                        socket=None;
                        let next=if let Some(action)=action {attach.control(binding,action).await} else {attach.info("pty.get",attach.target.info_request()).await};
                        match next {
                            Ok((next, next_binding)) if binding.generation==next_binding.generation=>{
                                let (rows,cols)=dimensions(&next)?;
                                emulator.screen_mut().set_size(rows,cols);
                                info=next; binding=next_binding; replay.reconnect();
                                status = "Connecting".into();
                                connecting = Some(Box::pin(attach.connect(binding,replay.offset())));
                            }
                            Ok(_)=>{status="Terminal generation changed · close and reopen".into();}
                            Err(_)=>{
                                status = if action.is_some() { "Unable to change terminal control" } else { "Unable to connect to terminal" }.into();
                                retry.schedule(Duration::from_secs(1));
                            }
                        }
                    } else if let Key::Wheel{up,..}=key {
                        selection = OutputSelection::default();
                        painted_output = None;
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

    #[compio::test]
    async fn inspector_reports_a_rejected_socket_upgrade_without_ticket_details() {
        use compio::{
            io::{AsyncBufRead, AsyncWriteExt, BufReader},
            net::TcpListener,
        };

        async fn read_line<R: AsyncBufRead>(reader: &mut R, out: &mut String) -> io::Result<usize> {
            let mut buf = Vec::new();
            loop {
                let available = reader.fill_buf().await?;
                if available.is_empty() {
                    break;
                }
                let (done, used) = match available.iter().position(|&b| b == b'\n') {
                    Some(pos) => (true, pos + 1),
                    None => (false, available.len()),
                };
                buf.extend_from_slice(&available[..used]);
                reader.consume(used);
                if done {
                    break;
                }
            }
            let n = buf.len();
            let text = String::from_utf8(buf)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            out.push_str(&text);
            Ok(n)
        }

        let location = Location {
            directory: "/synthetic".into(),
            workspace_id: Some("ws_fixture".into()),
        };
        let target = Target {
            location: &location,
            session: "ses_fixture",
            id: "pty_fixture",
        };
        let binding = Binding {
            generation: 4,
            fence: 9,
            owner: Owner::User,
        };
        let ticket = "synthetic-upgrade-ticket";
        let response = json!({
            "location": {"directory": location.directory, "workspaceID": location.workspace_id},
            "data": {
                "generation": binding.generation,
                "fence": binding.fence,
                "access": "control",
                "ticket": ticket,
            },
        });
        let endpoint = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin =
            url::Url::parse(&format!("http://{}", endpoint.local_addr().unwrap())).unwrap();
        let reject_upgrade = async {
            let (stream, _) = endpoint.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut request = String::new();
            read_line(&mut stream, &mut request).await.unwrap();
            let path = request
                .strip_prefix("GET ")
                .and_then(|line| line.strip_suffix(" HTTP/1.1\r\n"))
                .unwrap();
            let request_url = origin.join(path).unwrap();
            assert_eq!(request_url.path(), "/api/pty/pty_fixture/connect");
            let query: std::collections::BTreeMap<_, _> = request_url.query_pairs().collect();
            assert_eq!(query["location[directory]"], "/synthetic");
            assert_eq!(query["location[workspace]"], "ws_fixture");
            assert_eq!(query["sessionID"], "ses_fixture");
            assert_eq!(query["generation"], "4");
            assert_eq!(query["access"], "control");
            assert_eq!(query["fence"], "9");
            assert_eq!(query["offset"], "12");
            assert_eq!(query["ticket"], ticket);
            loop {
                let mut line = String::new();
                assert_ne!(read_line(&mut stream, &mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
            }
            stream
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .0
                .unwrap();
        };
        let (result, ()) = compio::time::timeout(Duration::from_secs(5), async {
            futures_util::join!(
                target.connect(&origin, &response, binding, 12),
                reject_upgrade
            )
        })
        .await
        .unwrap();
        let (socket, status) = connection_result(result);
        assert!(socket.is_none());
        assert_eq!(status, "Unable to connect to terminal");
    }

    #[test]
    #[cfg(unix)]
    fn inspector_safe_retry_surfaces_render_through_a_real_pty() {
        use std::{fs::File, io::Read, os::fd::FromRawFd};
        let size = (80, 12);
        let render = |screen: Frame| {
            let (mut master, mut slave) = (-1, -1);
            assert_eq!(
                unsafe {
                    libc::openpty(
                        &mut master,
                        &mut slave,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                },
                0
            );
            let (mut master, mut slave) =
                unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
            let reader = std::thread::spawn(move || {
                let mut bytes = Vec::new();
                if let Err(error) = master.read_to_end(&mut bytes) {
                    assert_eq!(error.raw_os_error(), Some(libc::EIO));
                }
                bytes
            });
            std::io::Write::write_all(&mut slave, &crate::ui::ansi(&screen)).unwrap();
            drop(slave);
            let mut emulator = vt100::Parser::new(12, 80, 0);
            emulator.process(&reader.join().unwrap());
            emulator.screen().contents()
        };
        let metadata = render(metadata_frame(size, false));
        assert!(metadata.contains("Unable to load Session terminal"));
        assert!(metadata.contains("r Retry · Esc Close view"));
        let footer_row = (size.1 - 3) / 2 + 2;
        let left = (size.0 - crate::terminal::cell_width(metadata_footer(false))) / 2;
        assert_eq!(
            metadata_key(
                Key::Click {
                    row: footer_row,
                    col: left
                },
                size,
                false
            ),
            Key::Char('r')
        );
        assert_eq!(
            metadata_key(
                Key::Click {
                    row: footer_row,
                    col: left + 11
                },
                size,
                false
            ),
            Key::Escape
        );

        let (socket, label) =
            connection_result::<()>(Err(io::Error::other("private path and ticket=hidden")));
        assert!(socket.is_none());
        let emulator = vt100::Parser::new(3, 20, 0);
        let connection = render(super::frame(
            size,
            emulator.screen(),
            &json!({"title":"Retained terminal"}),
            label,
            Owner::User,
            false,
            false,
        ));
        assert!(connection.contains("Retained terminal"));
        assert!(connection.contains("Unable to connect to terminal"));
        assert!(connection.contains("r reconnect"));
        assert!(!connection.contains("ticket=hidden"));
        assert!(!connection.contains("Fit terminal to pane"));
    }

    #[test]
    fn inspector_lifecycle_checks_exact_ownership_and_monotonic_fences() {
        let location = Location {
            directory: "/repo".into(),
            workspace_id: Some("wrk_own".into()),
        };
        let target = Target {
            location: &location,
            session: "ses_own",
            id: "pty_own",
        };
        let epoch = "epoch-own";
        let event = |kind, data| {
            json!({
                "type": kind, "sourceEpoch": epoch,
                "location": {"directory":"/repo", "workspaceID":"wrk_own"}, "data": data
            })
        };
        let updated = |id, owner, fence| {
            event(
                "pty.updated",
                json!({"info":{
                    "id":id, "sessionID":owner, "title":"Updated", "generation":3,
                    "control":{"owner":"paused","fence":fence}
                }}),
            )
        };
        let old = Binding {
            generation: 3,
            fence: 6,
            owner: Owner::User,
        };
        let Some(PtyLifecycle::Updated(info, binding)) =
            lifecycle(&updated("pty_own", "ses_own", 7), &target, epoch)
        else {
            panic!("expected owned terminal update");
        };
        assert_eq!(info["title"], "Updated");
        assert!(accepts_update(old, binding));
        assert!(!accepts_update(binding, old));
        assert!(!accepts_update(
            old,
            Binding {
                owner: Owner::Paused,
                ..old
            }
        ));
        assert!(!accepts_update(
            old,
            Binding {
                generation: 4,
                ..binding
            }
        ));
        assert!(lifecycle(&updated("pty_foreign", "ses_own", 7), &target, epoch).is_none());
        assert!(lifecycle(&updated("pty_own", "ses_foreign", 7), &target, epoch).is_none());
        assert!(lifecycle(&updated("pty_own", "ses_own", 7), &target, "another-epoch").is_none());
        let mut foreign = event("pty.deleted", json!({"id":"pty_own"}));
        foreign["location"]["workspaceID"] = json!("wrk_other");
        assert!(lifecycle(&foreign, &target, epoch).is_none());
        assert!(matches!(
            lifecycle(
                &event("pty.exited", json!({"id":"pty_own","exitCode":0})),
                &target,
                epoch
            ),
            Some(PtyLifecycle::Exited)
        ));
        assert!(matches!(
            lifecycle(
                &event("pty.deleted", json!({"id":"pty_own"})),
                &target,
                epoch
            ),
            Some(PtyLifecycle::Deleted)
        ));
        assert!(matches!(
            lifecycle(
                &json!({
                    "kind": "INDEX_NOTICE_PTY_CHANGED",
                    "event_type": "pty.updated",
                    "request_id": "pty_own",
                    "session_id": "ses_own",
                    "directory": "/repo",
                    "workspace_id": "wrk_own"
                }),
                &target,
                epoch
            ),
            Some(PtyLifecycle::Refresh)
        ));
        assert!(
            lifecycle(
                &json!({
                    "kind": "INDEX_NOTICE_PTY_CHANGED",
                    "event_type": "pty.updated",
                    "request_id": "pty_own",
                    "session_id": "ses_foreign",
                    "directory": "/repo",
                    "workspace_id": "wrk_own"
                }),
                &target,
                epoch
            )
            .is_none()
        );
        assert!(matches!(
            lifecycle(
                &json!({
                    "kind": "INDEX_NOTICE_PTY_CHANGED",
                    "event_type": "pty.exited",
                    "request_id": "pty_own"
                }),
                &target,
                epoch
            ),
            Some(PtyLifecycle::Exited)
        ));
        assert!(matches!(
            lifecycle(
                &json!({
                    "kind": "INDEX_NOTICE_PTY_CHANGED",
                    "event_type": "pty.deleted",
                    "request_id": "pty_own"
                }),
                &target,
                epoch
            ),
            Some(PtyLifecycle::Deleted)
        ));
    }

    #[test]
    fn inspector_footer_matches_control_ownership_and_click_targets() {
        use InspectorAction::*;
        let emulator = vt100::Parser::new(4, 20, 5);
        let info = json!({"title": "Terminal", "control": {"owner": "paused"}});
        let frame = |owner, ready| {
            super::frame(
                (80, 12),
                emulator.screen(),
                &info,
                "Synchronized",
                owner,
                ready,
                false,
            )
        };
        let paused = frame(Owner::Paused, true);
        let line = &paused.lines[10].text;
        assert_eq!(line, "Take control · Resume agent · Close view");
        assert_eq!(action_at(Owner::Paused, true, false, 0), Some(Take));
        assert_eq!(action_at(Owner::Paused, true, false, 12), None);
        assert_eq!(action_at(Owner::Paused, true, false, 15), Some(Resume));
        assert_eq!(action_at(Owner::Paused, true, false, 30), Some(Close));
        assert_eq!(
            frame(Owner::User, true).lines[10].text,
            "Return control · Fit terminal to pane · Close view"
        );
        assert_eq!(action_at(Owner::User, true, false, 0), Some(Return));
        assert_eq!(action_at(Owner::User, true, false, 17), Some(Fit));
        assert_eq!(frame(Owner::Agent, false).lines[10].text, "Close view");
        assert_eq!(action_at(Owner::Agent, false, false, 15), None);
    }

    #[test]
    fn inspector_selection_copies_only_painted_pty_cells() {
        let mut emulator = vt100::Parser::new(3, 20, 5);
        emulator.process("a雪c\r\nnext".as_bytes());
        let mut visible = super::frame(
            (80, 8),
            emulator.screen(),
            &json!({"title": "No copy"}),
            "Ready",
            Owner::User,
            true,
            false,
        );
        let mut selection = OutputSelection::default();
        assert!(!selection.mouse(&Key::MouseDown { row: 0, col: 0 }, &visible, 3, 20));
        assert!(selection.mouse(&Key::MouseDown { row: 2, col: 2 }, &visible, 3, 20));
        assert!(selection.mouse(&Key::MouseDrag { row: 3, col: 1 }, &visible, 3, 20));
        assert!(selection.mouse(&Key::Click { row: 3, col: 1 }, &visible, 3, 20));
        assert_eq!(selection.text().as_deref(), Some("雪c\nne"));
        selection.highlight(&mut visible);
        assert!(
            visible.lines[2]
                .spans
                .iter()
                .any(|(style, _)| style.background_color == Some(crate::style::Color::DarkGrey))
        );

        let line = action_row(Owner::Agent, true, true);
        assert_eq!(line.text, "Take control · Copy selection · Close view");
        assert_eq!(
            action_at(Owner::Agent, true, true, 15),
            Some(InspectorAction::Copy)
        );
        assert!(!selection.mouse(&Key::Click { row: 6, col: 15 }, &visible, 3, 20));
        assert_eq!(selection.text().as_deref(), Some("雪c\nne"));
    }

    #[test]
    fn inspector_selection_tracks_painted_cells_across_live_output() {
        let mut emulator = vt100::Parser::new(3, 20, 5);
        let render = |emulator: &vt100::Parser| {
            super::frame(
                (20, 8),
                emulator.screen(),
                &json!({}),
                "Ready",
                Owner::Agent,
                true,
                false,
            )
        };
        emulator.process(b"abcd");
        let mut selection = OutputSelection::default();
        let visible = render(&emulator);
        assert!(selection.mouse(&Key::MouseDown { row: 2, col: 0 }, &visible, 3, 20));
        assert!(selection.mouse(&Key::MouseDrag { row: 2, col: 2 }, &visible, 3, 20));
        assert!(selection.mouse(&Key::Click { row: 2, col: 2 }, &visible, 3, 20));
        assert_eq!(selection.text().as_deref(), Some("abc"));

        emulator.process(b"efg");
        selection.refresh_frame(&render(&emulator));
        assert_eq!(selection.text().as_deref(), Some("abc"));

        emulator.process(b"\rXYZ");
        assert_eq!(selection.text().as_deref(), Some("abc"));
        let mut visible = render(&emulator);
        selection.refresh_frame(&visible);
        assert_eq!(selection.text().as_deref(), Some("XYZ"));
        selection.highlight(&mut visible);
        assert_eq!(
            visible.lines[2].spans[0].0.background_color,
            Some(crate::style::Color::DarkGrey)
        );
    }

    #[test]
    fn lost_terminal_output_retains_verified_cells_and_blocks_reconnect() {
        let mut retry = Retry::default();
        let mut emulator = vt100::Parser::new(3, 20, 0);
        let mut replay = Replay::new(1);
        let mut receive = |control| retry.apply_output(&mut replay, &mut emulator, &frame(control));
        receive(json!({"type":"replay","generation":1,"startOffset":0,"endOffset":3,"gap":false}))
            .unwrap();
        receive(json!({"type":"chunk","generation":1,"startOffset":0,"endOffset":3})).unwrap();
        retry
            .apply_output(&mut replay, &mut emulator, &[1, b'a', b'b', b'c'])
            .unwrap();
        assert!(replay.synchronized());
        assert_eq!(replay.offset(), 3);

        // An ordinary disconnect leaves the replay cursor usable for another attachment.
        retry.schedule(Duration::ZERO);
        assert!(retry.due());
        assert!(retry.can_reconnect(false));
        retry.clear();
        replay.reconnect();
        retry
            .apply_output(
                &mut replay,
                &mut emulator,
                &frame(json!({"type":"replay","generation":1,"startOffset":3,"endOffset":3,"gap":false})),
            )
            .unwrap();
        assert!(replay.synchronized());

        replay.reconnect();
        let error = retry
            .apply_output(
                &mut replay,
                &mut emulator,
                &frame(json!({"type":"replay","generation":1,"startOffset":3,"endOffset":5,"gap":true})),
            )
            .unwrap_err();
        retry.clear();
        retry.schedule(Duration::ZERO);
        assert!(!retry.can_reconnect(false));
        assert!(!retry.due());
        assert!(!replay.synchronized());
        assert_eq!(replay.offset(), 3);
        assert_eq!(emulator.screen().contents(), "abc");

        let painted = super::frame(
            (80, 12),
            emulator.screen(),
            &json!({"title":"Retained terminal"}),
            &format!("{error} · close and reopen"),
            Owner::User,
            false,
            !retry.can_reconnect(false),
        );
        assert!(painted.lines[1].text.contains("close and reopen"));
        let output = painted.lines[2]
            .spans
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<String>();
        assert!(output.starts_with("abc"));
        assert_eq!(painted.lines[10].text, "Close view");
        assert_eq!(painted.lines[11].text, "Esc close");
        assert_eq!(painted.cursor, None);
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
