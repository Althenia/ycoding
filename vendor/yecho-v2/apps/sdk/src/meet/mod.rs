mod api;
mod media;

use crate::{Cancellation, Error, Result, Secret, Target, Transport, TransportEvent, now_ms};
use api::{Api, Status};
use media::Frame;
use serde::{Deserialize, Serialize};
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Arc,
        mpsc::{self, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket};
use url::Url;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub base_url: String,
    pub callback_url: String,
    pub callback_port: u16,
    pub use_login: bool,
    pub login_group_name: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8780".into(),
            callback_url: "wss://host.containers.internal:8781/yecho".into(),
            callback_port: 8765,
            use_login: false,
            login_group_name: String::new(),
        }
    }
}

fn origin(raw: &str, path: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
        || url.host().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let base = &url[..url::Position::BeforePath];
    if raw != format!("{base}{path}") {
        return false;
    }
    match url.scheme() {
        "wss" => !path.is_empty(),
        "https" => path.is_empty(),
        "http" => path.is_empty() && url.host_str() == Some("127.0.0.1"),
        _ => false,
    }
}

fn valid_room(url: &str) -> bool {
    let Some(code) = url.strip_prefix("https://meet.google.com/") else {
        return false;
    };
    code.len() == 12
        && code.bytes().enumerate().all(|(i, b)| {
            if i == 3 || i == 8 {
                b == b'-'
            } else {
                b.is_ascii_lowercase()
            }
        })
}

pub(crate) fn reconcile(config: &Config, secret: &Secret, attempt: &str) -> Result<()> {
    if !origin(&config.base_url, "") {
        return Err(api::departure());
    }
    Api::new(config, None, secret, Some(attempt))?.confirm_departure()
}

fn setup<'a>(c: &Config, target: &'a Target) -> Result<(&'a str, TcpListener)> {
    let invalid = || {
        Error::new(
            "meet_url",
            "Use a Meet link in the form https://meet.google.com/abc-defg-hij.",
        )
    };
    let Target::Meet { url } = target else {
        return Err(invalid());
    };
    if !valid_room(url) {
        return Err(invalid());
    }
    if !origin(&c.base_url, "")
        || !origin(&c.callback_url, "/yecho")
        || matches!(c.callback_port, 0 | 8780 | 8781)
    {
        return Err(Error::new(
            "meet_settings",
            "Set the HTTPS management origin (HTTP only on 127.0.0.1), WSS /yecho callback and a local port other than 8780 or 8781.",
        ));
    }
    let name = &c.login_group_name;
    if c.use_login == name.is_empty()
        || name.trim() != name
        || name.len() > 128
        || name.contains('@')
        || name.chars().any(char::is_control)
    {
        return Err(Error::new(
            "meet_login",
            "Select a named Google Meet SAML group for signed-in bots. Leave the group empty for guest access.",
        ));
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, c.callback_port))
        .map_err(|_| Error::new("meet_port", "The local Meet callback port is unavailable."))?;
    listener
        .set_nonblocking(true)
        .map_err(|_| media::route_error())?;
    Ok((url, listener))
}

pub fn preflight(config: &Config, target: &Target) -> Result<()> {
    setup(config, target).map(|_| ())
}

fn connect(
    c: &Config,
    target: &Target,
    secret: &Secret,
    cancel: &Cancellation,
) -> Result<(Api, TcpListener)> {
    cancel.check()?;
    let (room, listener) = setup(c, target)?;
    let api = Api::new(c, Some(room), secret, None)?;
    api.probe(c, &listener, cancel)?;
    Ok((api, listener))
}

pub fn check_service(
    config: &Config,
    target: &Target,
    secret: &Secret,
    cancel: &Cancellation,
) -> Result<()> {
    connect(config, target, secret, cancel).map(|_| ())
}

pub fn join(
    config: &Config,
    target: &Target,
    secret: &Secret,
    cancel: &Cancellation,
) -> Result<Box<dyn Transport>> {
    cancel.check()?;
    let (room, listener) = setup(config, target)?;
    let api = Api::new(config, Some(room), secret, cancel.attempt_id())?;
    cancel.authorize(target)?;
    api.probe(config, &listener, cancel)?;
    let path = format!("/yecho/{}", media::nonce()?);
    let api = Arc::new(api);
    let mut permit = true;
    let mut early = None;
    let bot = thread::scope(|scope| {
        let worker = thread::Builder::new()
            .name("meet-create".into())
            .spawn_scoped(scope, || api.create(config, &path, cancel))
            .map_err(|_| Error::new("meet_worker", "Cannot start Meet creation."))?;
        let callback = (|| {
            while !worker.is_finished() && early.is_none() {
                cancel.check()?;
                early = media::accept(&listener, &path, &mut permit, cancel)?;
                if early.is_none() {
                    thread::park_timeout(Duration::from_millis(5));
                }
            }
            if let Some(socket) = &early {
                socket.get_ref().set_nonblocking(true).map_err(|_| lost())?;
            }
            cancel.check()
        })();
        let bot = worker.join().map_err(|_| api::departure())??;
        if let Err(err) = callback {
            early = None;
            api.leave(&bot)?;
            return Err(err);
        }
        Ok(bot)
    })?;
    let (stop_tx, stop_rx) = mpsc::sync_channel(1);
    let (state_tx, state_rx) = mpsc::sync_channel(2);
    let worker = api.clone();
    let shutdown = cancel.clone();
    let id = bot.id.clone();
    let current = bot.clone();
    let output_closed = Cancellation::default();
    let on_stop = output_closed.clone();
    let Ok(handle) = thread::Builder::new()
        .name("meet-status".into())
        .spawn(move || worker.monitor(current, shutdown, stop_rx, state_tx, on_stop))
    else {
        api.leave(&bot)?;
        return Err(Error::new("meet_worker", "Cannot monitor Meet membership."));
    };
    let mut session = Session {
        listener: early.is_none().then_some(listener),
        permit,
        output_closed,
        path,
        id,
        cancel: cancel.clone(),
        stop: stop_tx,
        updates: state_rx,
        handle: Some(handle),
        uncertain: false,
        admitted: None,
        socket: early,
        ready: false,
        media: false,
        muted: false,
        listening: true,
        since: 0,
        buffered: None,
        last_ping: Instant::now(),
        last_response: Instant::now(),
        ended: false,
    };
    if let Err(e) = cancel.check() {
        session.leave()?;
        return Err(e);
    }
    Ok(Box::new(session))
}

struct Session {
    permit: bool,
    output_closed: Cancellation,
    listener: Option<TcpListener>,
    path: String,
    id: String,
    cancel: Cancellation,
    stop: mpsc::SyncSender<()>,
    updates: mpsc::Receiver<Status>,
    handle: Option<JoinHandle<Result<()>>>,
    uncertain: bool,
    admitted: Option<Instant>,
    socket: Option<WebSocket<TcpStream>>,
    ready: bool,
    media: bool,
    muted: bool,
    listening: bool,
    since: u64,
    buffered: Option<Vec<i16>>,
    last_ping: Instant,
    last_response: Instant,
    ended: bool,
}

fn lost() -> Error {
    Error::new(
        "meet_stream",
        "The Meet audio connection closed or stalled. Leave before preparing another call.",
    )
}

impl Session {
    fn stop(&mut self) {
        self.ended = true;
        self.output_closed.cancel();
        self.buffered = None;
        self.listener = None;
        self.socket = None;
        let _ = self.stop.try_send(());
    }

    fn send(&mut self, message: Message) -> Result<()> {
        let socket = self.socket.as_mut().ok_or_else(lost)?;
        if socket.send(message).is_err() {
            self.stop();
            return Err(lost());
        }
        Ok(())
    }

    fn next(&mut self) -> Result<Option<TransportEvent>> {
        self.cancel.check()?;
        match self.updates.try_recv() {
            Ok(Status::Ended(reason)) => {
                self.stop();
                return Ok(Some(TransportEvent::Disconnected(reason)));
            }
            Ok(Status::Admitted) => {
                self.admitted = Some(Instant::now());
                return Ok(Some(TransportEvent::Admitted));
            }
            Err(TryRecvError::Disconnected) => return Err(lost()),
            Err(TryRecvError::Empty) => (),
        }
        if self.ready && !self.media {
            self.media = true;
            return Ok(Some(TransportEvent::Media));
        }
        if let Some(pcm) = self.buffered.take() {
            return Ok(Some(TransportEvent::Audio { speaker: None, pcm }));
        }
        if !self.ready
            && self
                .admitted
                .is_some_and(|start| start.elapsed() > Duration::from_secs(45))
        {
            return Err(media::route_error());
        }
        if let Some(listener) = self.listener.as_ref()
            && let Some(socket) =
                media::accept(listener, &self.path, &mut self.permit, &self.cancel)?
        {
            socket.get_ref().set_nonblocking(true).map_err(|_| lost())?;
            self.socket = Some(socket);
            self.listener = None;
            self.last_response = Instant::now();
            self.last_ping = Instant::now();
        }
        let Some(socket) = self.socket.as_mut() else {
            return Ok(None);
        };
        if self.last_response.elapsed() > Duration::from_secs(15) {
            return Err(lost());
        }
        if self.last_ping.elapsed() >= Duration::from_secs(5) {
            socket
                .send(Message::Ping(Default::default()))
                .map_err(|_| lost())?;
            self.last_ping = Instant::now();
        }
        for _ in 0..16 {
            let message = match socket.read() {
                Ok(message) => message,
                Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => {
                    return Ok(None);
                }
                Err(_) => return Err(lost()),
            };
            self.last_response = Instant::now();
            let text = match message {
                Message::Text(text) => text,
                Message::Ping(_) | Message::Pong(_) => continue,
                _ => return Err(lost()),
            };
            match media::decode(&text, &self.id, self.since)? {
                Frame::Muted => {
                    self.muted = true;
                    return Ok(Some(TransportEvent::Muted(true)));
                }
                Frame::Dropped => return Ok(Some(TransportEvent::Dropped(1))),
                Frame::Mixed(pcm, muted) => {
                    if muted && !self.muted {
                        self.muted = true;
                        return Ok(Some(TransportEvent::Muted(true)));
                    }
                    if self.admitted.is_none() {
                        continue;
                    }
                    if !self.ready {
                        self.ready = true;
                        if self.listening {
                            self.buffered = Some(pcm);
                        }
                        return Ok(Some(TransportEvent::Ready));
                    }
                    if self.listening {
                        return Ok(Some(TransportEvent::Audio { speaker: None, pcm }));
                    }
                }
            }
        }
        Ok(None)
    }
}

impl Transport for Session {
    fn poll(&mut self, timeout: Duration) -> Result<Option<TransportEvent>> {
        if self.ended {
            return Ok(None);
        }
        let start = Instant::now();
        loop {
            match self.next() {
                Ok(None) if start.elapsed() < timeout => thread::park_timeout(
                    timeout
                        .saturating_sub(start.elapsed())
                        .min(Duration::from_millis(4)),
                ),
                Err(e) => {
                    self.stop();
                    return Err(e);
                }
                event => return event,
            }
        }
    }

    fn play(&mut self, pcm: &[i16]) -> Result<()> {
        self.cancel.check()?;
        if self.ended
            || self.output_closed.cancelled()
            || !self.media
            || self.muted
            || self.handle.as_ref().is_none_or(JoinHandle::is_finished)
            || self.last_response.elapsed() > Duration::from_secs(15)
        {
            return Err(Error::new(
                "meet_output",
                "Meet is not ready for public audio or the host muted the bot.",
            ));
        }
        if pcm.len() != 480 {
            return Err(Error::new("meet_pcm", "Send 20 ms mono PCM at 24 kHz."));
        }
        self.send(media::output(
            pcm,
            self.cancel.expires.ok_or(crate::EXPIRED)?,
        ))
    }

    fn interrupt(&mut self) -> Result<()> {
        if !self.ready || self.ended {
            return Ok(());
        }
        self.send(Message::text(r#"{"trigger":"yecho.clear"}"#))
    }

    fn set_listening(&mut self, enabled: bool) -> Result<()> {
        if self.listening != enabled {
            self.listening = enabled;
            self.buffered = None;
            self.since = now_ms() + 1;
        }
        Ok(())
    }

    fn leave(&mut self) -> Result<()> {
        let _ = self.interrupt();
        self.stop();
        if let Some(handle) = self.handle.take() {
            self.uncertain = !matches!(handle.join(), Ok(Ok(())));
        }
        if self.uncertain {
            Err(api::departure())
        } else {
            Ok(())
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.leave();
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::{Config, check_service};
    use crate::{Secret, Target, attempt::stall};
    use std::{net::TcpListener, time::Duration};

    #[test]
    fn cancelling_a_blackholed_service_check_returns_promptly() {
        let hole = stall::address();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let config = Config {
            base_url: format!("http://{}", hole.address),
            callback_port: port,
            ..Config::default()
        };
        let target = Target::Meet {
            url: "https://meet.google.com/abc-defg-hij".into(),
        };
        let key = Secret::new("a".repeat(32));
        let (elapsed, code) = stall::cancelled_after(|cancel| {
            check_service(&config, &target, &key, cancel)
                .err()
                .unwrap()
                .code
        });
        assert_eq!(code, "cancelled");
        assert!(elapsed < Duration::from_millis(250), "took {elapsed:?}");
    }
}
