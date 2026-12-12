use crate::{
    client::Cancellation,
    runtime as time,
    session_tools::{Owner, Session},
    ui::{Page, State},
    workspace::{Lease, Workspace, WorkspaceError, location_scope},
};
use futures_util::FutureExt as _;
use serde_json::Value;
use std::{io, path::Path, process::Stdio, sync::Arc, time::Duration};
use ycoding_client::{
    Location,
    terminal::{Binding, Control, Owner as TerminalOwner, Replay, Socket, TIMEOUT, Target},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub token: u64,
    pub revision: Option<u64>,
    pub generation: u64,
    pub owner: Owner,
    pub kind: Kind,
    pub cancel: Cancellation,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Terminal(String),
    Editor,
    Draft { directory: String, text: String },
}

impl Request {
    pub(crate) fn current(&self, state: &State) -> bool {
        !self.cancel.is_cancelled()
            && self.generation == state.connection.generation
            && self.revision == state.connection.revision()
            && state.page == Page::Chat
            && match &self.owner {
                Owner::Session(owner) => state.chat.tool_session.as_ref() == Some(owner),
                Owner::NewChat(_) => {
                    state.chat.session.is_none() && matches!(self.kind, Kind::Draft { .. })
                }
            }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Pending,
    Terminal(Arc<TerminalView>),
    Editor {
        status: &'static str,
        selection: Option<Value>,
    },
    Draft(Option<String>),
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalView {
    pub epoch: u64,
    pub owner: TerminalOwner,
    pub synchronized: bool,
    pub contents: String,
    pub rows: u16,
    pub cols: u16,
    pub running: bool,
    pub exit_code: Option<u64>,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Key {
        key: String,
        text: Option<String>,
        control: bool,
        alt: bool,
        shift: bool,
    },
    Paste(String),
    Control(Control),
    Fit {
        rows: u16,
        cols: u16,
    },
    Scroll(isize),
}

pub(crate) async fn run(
    workspace: &Workspace,
    request: &Request,
    commands: async_channel::Receiver<(u64, Command)>,
    publish: impl Fn(Content),
) {
    let output = {
        let mut cancelled = std::pin::pin!(request.cancel.cancelled().fuse());
        let mut work = std::pin::pin!(
            async {
                if let Kind::Draft { directory, text } = &request.kind {
                    return edit_draft(directory, text)
                        .await
                        .map(|text| Some(Content::Draft(text)));
                }
                let Owner::Session(owner) = &request.owner else {
                    return Err("Open a Session first.".into());
                };
                let Some(revision) = request.revision else {
                    return Err("Connect to a backend first.".into());
                };
                if owner.standalone || !Path::new(&owner.directory).is_absolute() {
                    return Err("This Session has no working folder.".into());
                }
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|error| error.to_string())?;
                let mut lease_cancelled = std::pin::pin!(lease.cancel.cancelled().fuse());
                let mut inner = std::pin::pin!(
                    async {
                        let record =
                            time::timeout(TIMEOUT, workspace.session_at(&lease, &owner.id))
                                .await
                                .map_err(|_| "The Session read timed out.")?
                                .map_err(|error| error.to_string())?;
                        if Session::from(&record) != *owner {
                            return Err("The Session changed. Reopen Session actions.".into());
                        }
                        match &request.kind {
                            Kind::Terminal(id) => {
                                terminal(workspace, &lease, owner, id, commands, &publish).await
                            }
                            Kind::Editor => editor(&owner.directory, &publish).await,
                            Kind::Draft { .. } => Ok(()),
                        }
                        .map_err(|error| error.to_string())
                    }
                    .fuse()
                );
                futures_util::select_biased! {
                    _ = lease_cancelled => Ok(None),
                    result = inner => result.map(|()| None),
                }
            }
            .fuse()
        );
        futures_util::select_biased! {
            _ = cancelled => return,
            result = work => result,
        }
    };
    match output {
        Ok(Some(content)) => publish(content),
        Err(error) => publish(Content::Error(error)),
        Ok(None) => {}
    }
}

async fn edit_draft(directory: &str, text: &str) -> Result<Option<String>, String> {
    let edit = async {
        let Some(draft) =
            ycoding_client::draft_editor::Draft::from_env(text, Path::new(directory))?
        else {
            return Ok(None);
        };
        let mut command = draft.command();
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut guard = time::KillOnDrop::new(child.id());
        let status = time::spawn_blocking(move || {
            let mut child = child;
            child.wait()
        })
        .await
        .map_err(io::Error::from)??;
        guard.disarm();
        draft.finish(status).map(Some)
    };
    edit.await.map_err(|_: io::Error| {
        "The external editor could not complete. Continue editing here.".into()
    })
}

#[cfg(unix)]
pub(crate) async fn editor(directory: &str, publish: &impl Fn(Content)) -> io::Result<()> {
    use ycoding_client::{editor::zed_selection, editor_socket};
    let (_folder, locations) = see::sync::channel(directory.to_owned());
    let (events, received) = async_channel::bounded(8);
    let mut connection = std::pin::pin!(editor_socket::run(locations, events).fuse());
    let mut fallback = false;
    let mut tick = time::interval(Duration::from_secs(1));
    let mut zed = None;
    let mut selection = None;
    let mut status = "Connecting to IDE…";
    loop {
        publish(Content::Editor {
            status,
            selection: selection.clone(),
        });
        enum EditorEvent {
            Closed,
            Message(Result<Value, async_channel::RecvError>),
            Tick,
            Zed(Result<Result<Option<Value>, String>, compio::runtime::JoinError>),
        }
        let poll_tick = fallback && zed.is_none();
        let event = {
            let mut msg = std::pin::pin!(received.recv().fuse());
            let mut tick_fut = std::pin::pin!(
                async {
                    if poll_tick {
                        tick.tick().await;
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            let mut zed_fut = std::pin::pin!(
                async {
                    if let Some(handle) = zed.as_mut() {
                        handle.await
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            futures_util::select! {
                _ = connection => EditorEvent::Closed,
                event = msg => EditorEvent::Message(event),
                _ = tick_fut => EditorEvent::Tick,
                next = zed_fut => EditorEvent::Zed(next),
            }
        };
        match event {
            EditorEvent::Closed => return Ok(()),
            EditorEvent::Message(event) => {
                let Ok(event) = event else {
                    return Ok(());
                };
                if event["directory"].as_str() != Some(directory) {
                    continue;
                }
                match event["method"].as_str() {
                    Some("editor.connected") => {
                        fallback = false;
                        zed = None;
                        status = "IDE connected";
                        selection = None;
                    }
                    Some("editor.disconnected") => {
                        fallback = false;
                        zed = None;
                        status = "IDE disconnected. Reconnecting…";
                        selection = None;
                    }
                    Some("editor.unavailable") => {
                        if !fallback {
                            status = "No IDE selection is reported.";
                        }
                        fallback = true;
                    }
                    Some("selection_changed") if !fallback => {
                        if let Some(next) = editor_socket::selection(&event["params"]) {
                            selection = Some(next);
                        }
                    }
                    _ => {}
                }
            }
            EditorEvent::Tick => {
                let directory = directory.to_owned();
                zed = Some(time::spawn_blocking(move || {
                    zed_selection(Path::new(&directory))
                }));
            }
            EditorEvent::Zed(next) => {
                zed = None;
                match next {
                    Ok(Ok(next)) => {
                        selection = next;
                        status = if selection.is_some() {
                            "Zed selection"
                        } else {
                            "No IDE selection is reported."
                        };
                    }
                    _ => {
                        selection = None;
                        status = "IDE context could not be read. The draft remains available.";
                    }
                }
            }
        }
    }
}

#[cfg(not(unix))]
pub(crate) async fn editor(_: &str, _: &impl Fn(Content)) -> io::Result<()> {
    Err(io::Error::other(
        "IDE selection is unavailable on this platform",
    ))
}

struct Attachment<'a> {
    workspace: &'a Workspace,
    lease: &'a Lease,
    target: Target<'a>,
}

struct TerminalInfo {
    binding: Binding,
    size: (u16, u16),
    running: bool,
    exit_code: Option<u64>,
}

impl Attachment<'_> {
    async fn request(&self, name: &'static str, input: Value) -> Result<Value, WorkspaceError> {
        let scope = location_scope(&self.target.location.directory);
        let result = time::timeout(TIMEOUT, async {
            if name == "pty.get" {
                self.workspace.read(self.lease, name, scope, input).await
            } else {
                self.workspace.mutate(self.lease, name, scope, input).await
            }
        })
        .await;
        result.map_err(|_| {
            if name == "pty.get" {
                WorkspaceError::Read("Terminal read timed out.")
            } else {
                WorkspaceError::NotConfirmed("Terminal action was not confirmed.")
            }
        })?
    }

    async fn info(&self, name: &'static str, input: Value) -> io::Result<TerminalInfo> {
        let reply = self.request(name, input).await.map_err(io::Error::other)?;
        let (info, binding) = self.target.info(&reply)?;
        let size = &info["size"];
        let small = |key: &str, max| {
            size[key]
                .as_u64()
                .filter(|n| (1..=max).contains(n))
                .map(|n| n as u16)
        };
        let dimensions = small("rows", 200)
            .zip(small("cols", 500))
            .ok_or_else(|| io::Error::other("Invalid terminal size"))?;
        let running = match info["status"].as_str() {
            Some("running") => true,
            Some("exited") => false,
            _ => return Err(io::Error::other("Invalid terminal status")),
        };
        Ok(TerminalInfo {
            binding,
            size: dimensions,
            running,
            exit_code: info["exitCode"].as_u64(),
        })
    }

    async fn connect(&self, binding: Binding, offset: u64) -> io::Result<Socket> {
        let origin = self
            .lease
            .client
            .origin()
            .ok_or_else(|| io::Error::other("The terminal endpoint is unavailable"))?;
        let reply = self
            .request("pty.connectToken", self.target.ticket_request(binding))
            .await
            .map_err(io::Error::other)?;
        self.target.connect(origin, &reply, binding, offset).await
    }
}

struct Terminal {
    binding: Binding,
    replay: Replay,
    emulator: vt100::Parser,
    socket: Option<Socket>,
    epoch: u64,
    status: String,
    ended: bool,
    running: bool,
    exit_code: Option<u64>,
}

impl Terminal {
    fn detach(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.socket = None;
        self.replay.reconnect();
    }

    fn ready(&self) -> bool {
        self.running && self.socket.is_some() && self.replay.synchronized()
    }

    fn show(&self, publish: &impl Fn(Content)) {
        let (rows, cols) = self.emulator.screen().size();
        publish(Content::Terminal(Arc::new(TerminalView {
            epoch: self.epoch,
            owner: self.binding.owner,
            synchronized: self.ready(),
            contents: self.emulator.screen().contents(),
            rows,
            cols,
            running: self.running,
            exit_code: self.exit_code,
            status: self.status.clone(),
        })));
    }
}

async fn terminal(
    workspace: &Workspace,
    lease: &Lease,
    owner: &Session,
    id: &str,
    commands: async_channel::Receiver<(u64, Command)>,
    publish: &impl Fn(Content),
) -> io::Result<()> {
    let location = Location {
        directory: owner.directory.clone(),
        workspace_id: owner.workspace_id.clone(),
    };
    let attachment = Attachment {
        workspace,
        lease,
        target: Target {
            location: &location,
            session: &owner.id,
            id,
        },
    };
    let TerminalInfo {
        binding,
        size: (rows, cols),
        running,
        exit_code,
    } = attachment
        .info("pty.get", attachment.target.info_request())
        .await?;
    let mut terminal = Terminal {
        binding,
        replay: Replay::new(binding.generation),
        emulator: vt100::Parser::new(rows, cols, 2000),
        socket: None,
        epoch: 0,
        status: "Connecting…".into(),
        ended: false,
        running,
        exit_code,
    };
    if !running {
        terminal.ended = true;
        terminal.status = "Terminal ended".into();
        terminal.show(publish);
        return Ok(());
    }
    terminal.show(publish);
    match attachment.connect(binding, 0).await {
        Ok(socket) => terminal.socket = Some(socket),
        Err(error) => terminal.status = error.to_string(),
    }
    let interval = Duration::from_secs(1);
    let mut tick = time::interval_at(std::time::Instant::now() + interval, interval);
    loop {
        terminal.show(publish);
        let ready = terminal.ready();
        let binding = terminal.binding;
        let mut refresh = false;
        enum TerminalEvent {
            Socket(io::Result<Vec<u8>>),
            Command(Result<(u64, Command), async_channel::RecvError>),
            Tick,
        }
        let ended = terminal.ended;
        let event = {
            let mut socket_fut = std::pin::pin!(
                async {
                    if let Some(socket) = terminal.socket.as_mut() {
                        socket.next().await
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            let mut command_fut = std::pin::pin!(commands.recv().fuse());
            let mut tick_fut = std::pin::pin!(
                async {
                    if !ended {
                        tick.tick().await;
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            futures_util::select! {
                event = socket_fut => TerminalEvent::Socket(event),
                command = command_fut => TerminalEvent::Command(command),
                _ = tick_fut => TerminalEvent::Tick,
            }
        };
        match event {
            TerminalEvent::Socket(event) => match event {
                Ok(bytes) => match terminal.replay.frame(&bytes) {
                    Ok(data) => {
                        if let Some(data) = data {
                            terminal.emulator.process(data);
                        }
                        if terminal.replay.ended() {
                            terminal.socket = None;
                            terminal.ended = true;
                            terminal.status = "Terminal stream ended".into();
                            terminal.show(publish);
                            refresh = true;
                        } else {
                            terminal.status = if terminal.ready() {
                                "Synchronized"
                            } else {
                                "Replaying terminal output…"
                            }
                            .into();
                        }
                    }
                    Err(error) => {
                        terminal.detach();
                        terminal.status =
                            format!("{error}. Earlier output may no longer be retained.");
                        terminal.show(publish);
                        return Ok(());
                    }
                },
                Err(error) => {
                    terminal.detach();
                    terminal.status = error.to_string();
                }
            },
            TerminalEvent::Command(command) => {
                let Ok((epoch, command)) = command else {
                    return Ok(());
                };
                if epoch != terminal.epoch {
                    continue;
                }
                match command {
                    Command::Scroll(lines) => {
                        let pos = terminal.emulator.screen().scrollback();
                        terminal
                            .emulator
                            .screen_mut()
                            .set_scrollback(pos.saturating_add_signed(lines));
                    }
                    Command::Control(action) if ready && binding.permits(action) => {
                        terminal.detach();
                        terminal.status = "Changing terminal control…".into();
                        terminal.show(publish);
                        let result = attachment
                            .info(
                                "pty.control",
                                attachment.target.control_request(binding, action),
                            )
                            .await;
                        terminal.status = match result {
                            Ok(_) => "Reconnecting…".into(),
                            Err(error) => error.to_string(),
                        };
                        refresh = true;
                    }
                    Command::Fit { rows, cols }
                        if ready && binding.owner == TerminalOwner::User =>
                    {
                        match attachment
                            .info(
                                "pty.update",
                                attachment.target.size_request(binding, rows, cols),
                            )
                            .await
                        {
                            Ok(TerminalInfo {
                                binding: current,
                                size: (rows, cols),
                                running: true,
                                ..
                            }) if current == binding => {
                                terminal.emulator.screen_mut().set_size(rows, cols)
                            }
                            result => {
                                terminal.detach();
                                terminal.status = result.err().map_or_else(
                                    || "Terminal control changed".into(),
                                    |error| error.to_string(),
                                );
                                refresh = true;
                            }
                        }
                    }
                    input if ready && binding.owner == TerminalOwner::User => {
                        if let Some(data) = input_bytes(input, terminal.emulator.screen()) {
                            terminal.emulator.screen_mut().set_scrollback(0);
                            let socket = terminal
                                .socket
                                .as_mut()
                                .expect("Synchronized terminal socket");
                            if socket
                                .write(binding, &terminal.replay, data.into_bytes())
                                .await
                                .is_err()
                            {
                                terminal.detach();
                                terminal.status = "Terminal input delivery was not confirmed. Check the output before typing again.".into();
                            }
                        }
                    }
                    _ => {}
                }
            }
            TerminalEvent::Tick => {
                refresh = true;
            }
        }
        if !refresh {
            continue;
        }
        match attachment
            .info("pty.get", attachment.target.info_request())
            .await
        {
            Ok(TerminalInfo {
                binding: current,
                size: (rows, cols),
                running,
                exit_code,
            }) => {
                if current.generation != binding.generation {
                    terminal.detach();
                    terminal.status =
                        "Terminal generation changed. Select the terminal again to restart replay."
                            .into();
                    terminal.show(publish);
                    return Ok(());
                }
                if current != binding {
                    terminal.detach();
                }
                terminal.binding = current;
                terminal.running = running;
                terminal.exit_code = exit_code;
                if terminal.emulator.screen().size() != (rows, cols) {
                    terminal.emulator.screen_mut().set_size(rows, cols);
                }
                if terminal.socket.is_none() && !terminal.ended {
                    if !running {
                        terminal.ended = true;
                        terminal.status = "Terminal ended".into();
                        continue;
                    }
                    terminal.detach();
                    match attachment.connect(current, terminal.replay.offset()).await {
                        Ok(socket) => {
                            terminal.socket = Some(socket);
                            terminal.status = "Replaying terminal output…".into();
                        }
                        Err(error) => terminal.status = error.to_string(),
                    }
                }
            }
            Err(error) => {
                if !terminal.ended {
                    terminal.detach();
                    terminal.status = error.to_string();
                }
            }
        }
    }
}

fn input_bytes(command: Command, screen: &vt100::Screen) -> Option<String> {
    let data = match command {
        Command::Paste(text) if !text.is_empty() => {
            let text = text.replace("\r\n", "\r").replace('\n', "\r");
            if screen.bracketed_paste() {
                format!("\x1b[200~{}\x1b[201~", text.replace("\x1b[201~", ""))
            } else {
                text
            }
        }
        Command::Key {
            key,
            text,
            control,
            alt,
            shift,
        } => {
            let arrow = match key.as_str() {
                "up" => Some('A'),
                "down" => Some('B'),
                "right" => Some('C'),
                "left" => Some('D'),
                "home" => Some('H'),
                "end" => Some('F'),
                _ => None,
            };
            if let Some(arrow) = arrow {
                let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(control);
                if modifier != 1 {
                    format!("\x1b[1;{modifier}{arrow}")
                } else if screen.application_cursor() {
                    format!("\x1bO{arrow}")
                } else {
                    format!("\x1b[{arrow}")
                }
            } else {
                let data = match key.as_str() {
                    "enter" => "\r".into(),
                    "backspace" if control => "\x08".into(),
                    "backspace" => "\x7f".into(),
                    "delete" => "\x1b[3~".into(),
                    "insert" => "\x1b[2~".into(),
                    "pageup" => "\x1b[5~".into(),
                    "pagedown" => "\x1b[6~".into(),
                    "tab" if shift => "\x1b[Z".into(),
                    "tab" => "\t".into(),
                    "escape" => "\x1b".into(),
                    "f1" => "\x1bOP".into(),
                    "f2" => "\x1bOQ".into(),
                    "f3" => "\x1bOR".into(),
                    "f4" => "\x1bOS".into(),
                    "f5" => "\x1b[15~".into(),
                    "f6" => "\x1b[17~".into(),
                    "f7" => "\x1b[18~".into(),
                    "f8" => "\x1b[19~".into(),
                    "f9" => "\x1b[20~".into(),
                    "f10" => "\x1b[21~".into(),
                    "f11" => "\x1b[23~".into(),
                    "f12" => "\x1b[24~".into(),
                    "space" if control => "\0".into(),
                    "space" => " ".into(),
                    key if control && key.len() == 1 => {
                        let byte = key.as_bytes()[0].to_ascii_uppercase();
                        if !(b'@'..=b'_').contains(&byte) {
                            return None;
                        }
                        char::from(byte & 0x1f).to_string()
                    }
                    _ if control => return None,
                    _ => text.filter(|text| !text.chars().any(char::is_control))?,
                };
                if alt { format!("\x1b{data}") } else { data }
            }
        }
        _ => return None,
    };
    (!data.is_empty() && data.len() <= 65_536).then_some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_input_uses_cursor_and_paste_modes_without_unbounded_writes() {
        let mut emulator = vt100::Parser::new(24, 80, 0);
        let key = |key: &str, control| Command::Key {
            key: key.into(),
            text: None,
            shift: false,
            alt: false,
            control,
        };
        assert_eq!(
            input_bytes(key("up", false), emulator.screen()).as_deref(),
            Some("\x1b[A")
        );
        assert_eq!(
            input_bytes(key("c", true), emulator.screen()).as_deref(),
            Some("\x03")
        );
        emulator.process(b"\x1b[?1h\x1b[?2004h");
        assert_eq!(
            input_bytes(key("up", false), emulator.screen()).as_deref(),
            Some("\x1bOA")
        );
        assert_eq!(
            input_bytes(Command::Paste("a\r\nb\x1b[201~".into()), emulator.screen()).as_deref(),
            Some("\x1b[200~a\rb\x1b[201~")
        );
        assert_eq!(
            input_bytes(Command::Paste("x".repeat(65_536)), emulator.screen()),
            None
        );
    }

    #[test]
    fn inspector_scope_expires_on_location_session_or_connection_change() {
        let owner = Session {
            id: "ses_test".into(),
            directory: "/synthetic".into(),
            workspace_id: Some("ws_test".into()),
            parent_id: None,
            btw: false,
            standalone: false,
        };
        let mut state = State {
            page: Page::Chat,
            ..Default::default()
        };
        state.connection.phase = crate::ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 1,
        };
        state.chat.tool_session = Some(owner.clone());
        let request = Request {
            token: 1,
            revision: Some(5),
            generation: state.connection.generation,
            owner: Owner::Session(owner),
            kind: Kind::Terminal("pty_test".into()),
            cancel: Cancellation::default(),
        };
        assert!(request.current(&state));
        let mut different = state.clone();
        different.chat.tool_session.as_mut().unwrap().workspace_id = None;
        assert!(!request.current(&different));
        different = state.clone();
        different.chat.tool_session.as_mut().unwrap().id = "ses_other".into();
        assert!(!request.current(&different));
        different = state.clone();
        different.connection.generation = different.connection.generation.wrapping_add(1);
        assert!(!request.current(&different));
        request.cancel.cancel();
        assert!(!request.current(&state));
    }
}
