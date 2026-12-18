use super::{
    FRAME_BYTES, GEMINI_LIVE_ENDPOINT, Provider, VoiceClose, VoiceCommand, VoiceConfig, VoiceError,
    VoiceEvent,
    wire::{Actions, MAX_WIRE_BYTES, Protocol},
};
use crate::auth::{Auth, Credential, Input};
use compio::{net::TcpStream, time::timeout};
use compio_ws::{
    WebSocketStream,
    tungstenite::{
        Error as WsError, Message,
        client::IntoClientRequest,
        error::ProtocolError,
        protocol::{CloseFrame, WebSocketConfig, frame::coding::CloseCode},
    },
};
use futures_channel::oneshot;
use futures_util::{FutureExt, StreamExt};
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use url::{Host, Url};

const START_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const COMMAND_CAPACITY: usize = 32;
const EVENT_CAPACITY: usize = 128;

pub(super) type Socket = WebSocketStream<TcpStream>;

struct Request {
    command: VoiceCommand,
    reply: oneshot::Sender<Result<(), VoiceError>>,
}

#[derive(Default)]
struct EventQueue {
    events: VecDeque<VoiceEvent>,
    finished: bool,
}

impl EventQueue {
    fn append(&mut self, events: Vec<VoiceEvent>) -> Result<(), VoiceError> {
        let mut batch = VecDeque::with_capacity(events.len());
        for event in events {
            Self::discard(&mut self.events, &event);
            Self::discard(&mut batch, &event);
            batch.push_back(event);
        }
        if self.events.len() + batch.len() > EVENT_CAPACITY {
            return Err(VoiceError::Backpressure);
        }
        self.events.append(&mut batch);
        Ok(())
    }

    fn discard(events: &mut VecDeque<VoiceEvent>, cause: &VoiceEvent) {
        match cause {
            VoiceEvent::OutputInterrupted { output_id } => events.retain(|queued| {
                !matches!(queued, VoiceEvent::Audio { output_id: old, .. } if old == output_id)
            }),
            VoiceEvent::ToolCancelled { call_id } => events.retain(|queued| {
                !matches!(queued, VoiceEvent::ToolCall(call) if &call.call_id == call_id)
            }),
            _ => {}
        }
    }

    fn finish(&mut self, result: Result<VoiceClose, VoiceError>) {
        self.events
            .retain(|event| matches!(event, VoiceEvent::Usage(_)));
        self.events.push_back(match result {
            Ok(reason) => VoiceEvent::Closed(reason),
            Err(error) => VoiceEvent::Error(error),
        });
        self.finished = true;
    }
}

pub struct VoiceConnection {
    requests: async_channel::Sender<Request>,
    events: Arc<Mutex<EventQueue>>,
    wake: async_channel::Receiver<()>,
    abandoned: async_channel::Sender<()>,
}

impl VoiceConnection {
    pub async fn send(&self, command: VoiceCommand) -> Result<(), VoiceError> {
        if matches!(&command, VoiceCommand::Audio(pcm) if pcm.len() != FRAME_BYTES) {
            return Err(VoiceError::InvalidAudio);
        }
        if matches!(&command, VoiceCommand::Interrupt { output_id, .. } if !super::wire::valid_id(output_id))
        {
            return Err(VoiceError::InvalidAudio);
        }
        if let VoiceCommand::ToolResult(result) = &command {
            if !super::wire::valid_id(&result.call_id) {
                return Err(VoiceError::InvalidToolResult);
            }
            super::wire::tool_outcome(&result.outcome)?;
        }
        let (reply, result) = oneshot::channel();
        self.requests
            .try_send(Request { command, reply })
            .map_err(|error| match error {
                async_channel::TrySendError::Full(_) => VoiceError::Backpressure,
                async_channel::TrySendError::Closed(_) => VoiceError::Closed,
            })?;
        result.await.unwrap_or(Err(VoiceError::Closed))
    }

    pub async fn recv(&self) -> Option<VoiceEvent> {
        loop {
            {
                let mut queue = self.events.lock().ok()?;
                if let Some(event) = queue.events.pop_front() {
                    return Some(event);
                }
                if queue.finished {
                    return None;
                }
            }
            if self.wake.recv().await.is_err() {
                return self.events.lock().ok()?.events.pop_front();
            }
        }
    }
}

impl Drop for VoiceConnection {
    fn drop(&mut self) {
        self.abandoned.close();
        self.requests.close();
    }
}

pub(super) async fn connect(
    config: VoiceConfig,
    credential: Credential,
    mut protocol: Box<dyn Protocol + Send>,
) -> Result<VoiceConnection, VoiceError> {
    let (requests, request_rx) = async_channel::bounded(COMMAND_CAPACITY);
    let (abandoned, abandon_rx) = async_channel::bounded(1);
    let (wake_tx, wake) = async_channel::bounded(1);
    let events = Arc::new(Mutex::new(EventQueue::default()));
    let event_queue = events.clone();
    let connection = VoiceConnection {
        requests,
        events,
        wake,
        abandoned,
    };
    let (ready, setup) = oneshot::channel();
    compio::runtime::spawn(async move {
        let started = Instant::now();
        let conversation = async {
            let opened = futures_util::select_biased! {
                _ = abandon_rx.recv().fuse() => return Ok(VoiceClose::Client),
                opened = open(&config, credential, &mut *protocol).fuse() => opened,
            };
            let setup_result = opened.as_ref().map(|_| ()).map_err(|&error| error);
            if ready.send(setup_result).is_err() {
                return Ok(VoiceClose::Client);
            }
            run(opened?, &config, &mut *protocol, &request_rx, &event_queue, &wake_tx).await
        };
        let result = conversation.await;
        request_rx.close();
        while request_rx.try_recv().is_ok() {}
        if let Ok(mut queue) = event_queue.lock() {
            queue.finish(result);
        }
        wake_tx.close();
        tracing::debug!(provider = ?config.provider, outcome = ?result, uptime_ms = started.elapsed().as_millis() as u64, "voice provider connection ended");
    }).detach();
    setup.await.unwrap_or(Err(VoiceError::Closed))?;
    Ok(connection)
}

pub(super) async fn open(
    config: &VoiceConfig,
    credential: Credential,
    protocol: &mut dyn Protocol,
) -> Result<Socket, VoiceError> {
    timeout(START_TIMEOUT, async {
        let mut actions = Actions::default();
        protocol.begin(config, &mut actions)?;
        let mut socket = upgrade(config, credential).await?;
        send_messages(&mut socket, actions.outgoing).await?;
        while !protocol.ready() {
            let frame = socket.next().await;
            match handle_frame(&mut socket, config.provider, frame).await? {
                Incoming::Json(message) => {
                    let mut incoming = Actions::default();
                    protocol.receive(config, &message, &mut incoming)?;
                    if incoming.ending.is_some() || !incoming.events.is_empty() {
                        return Err(VoiceError::Protocol);
                    }
                    send_messages(&mut socket, incoming.outgoing).await?;
                }
                Incoming::Closed(_) => return Err(VoiceError::Transport),
                Incoming::Ignore => {}
            }
        }
        Ok(socket)
    })
    .await
    .map_err(|_| VoiceError::Timeout)?
}

async fn upgrade(config: &VoiceConfig, credential: Credential) -> Result<Socket, VoiceError> {
    let mut url = Url::parse(&config.endpoint).map_err(|_| VoiceError::InvalidConfig)?;
    let loopback = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    let path_valid = match config.provider {
        Provider::GeminiLive => {
            GEMINI_LIVE_ENDPOINT.strip_prefix("wss://generativelanguage.googleapis.com")
                == Some(url.path())
        }
        Provider::OpenAIRealtime => url.path() == "/v1/realtime",
        Provider::OpenAILive => url.path() == "/v1/live/sessions",
    };
    let valid_bcp47 = |value: &str| {
        (2..=35).contains(&value.len())
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if !(url.scheme() == "wss" || url.scheme() == "ws" && loopback)
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !path_valid
        || config.endpoint.len() > 2048
        || !valid_model(config)
        || config
            .instructions
            .as_ref()
            .is_some_and(|value| value.len() > 16 * 1024 || value.contains('\0'))
        || config
            .voice
            .as_ref()
            .is_some_and(|value| !super::wire::valid_id(value))
        || config
            .language
            .as_ref()
            .is_some_and(|value| !valid_bcp47(value))
        || config.translation.as_ref().is_some_and(|translation| {
            config.provider != Provider::GeminiLive
                || !valid_bcp47(&translation.target_language_code)
                || config.gemini_async_tools
                || config.sample.is_some()
        })
        || config
            .sample
            .as_ref()
            .is_some_and(|value| value.is_empty() || value.len() > 2048 || value.contains('\0'))
        || config
            .speed_percent
            .is_some_and(|speed| match config.provider {
                Provider::GeminiLive | Provider::OpenAILive => speed != 100,
                Provider::OpenAIRealtime => !(25..=150).contains(&speed),
            })
    {
        return Err(VoiceError::InvalidConfig);
    }
    let auth = match config.provider {
        Provider::GeminiLive => Auth::header("x-goog-api-key", credential),
        Provider::OpenAIRealtime => {
            url.query_pairs_mut().append_pair("model", &config.model);
            Auth::bearer(credential)
        }
        Provider::OpenAILive => Auth::bearer(credential),
    };
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| VoiceError::InvalidConfig)?;
    let headers = auth
        .apply(Input {
            method: "GET",
            url: url.as_str(),
            body: "",
            headers: std::mem::take(request.headers_mut()),
        })
        .map_err(|_| VoiceError::Authentication)?;
    *request.headers_mut() = headers;
    let _ = compio::rustls::crypto::ring::default_provider().install_default();
    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WIRE_BYTES))
        .max_frame_size(Some(MAX_WIRE_BYTES))
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_WIRE_BYTES * 2);
    let socket_config = compio_ws::Config::from(ws_config)
        .with_buffer_sizes(8 * 1024, MAX_WIRE_BYTES * 2)
        .disable_nagle(true);
    compio_ws::connect_async_with_config(request, socket_config)
        .await
        .map(|(socket, _)| socket)
        .map_err(|error| match error {
            WsError::Http(response) if matches!(response.status().as_u16(), 401 | 403) => {
                VoiceError::Authentication
            }
            WsError::Http(_) => VoiceError::Provider,
            _ => VoiceError::Transport,
        })
}

fn valid_model(config: &VoiceConfig) -> bool {
    match config.provider {
        Provider::GeminiLive => {
            let model = config
                .model
                .strip_prefix("models/")
                .unwrap_or(&config.model);
            let translate_ok = model != "gemini-4-live-translate"
                || (!config.gemini_async_tools && config.sample.is_none());
            translate_ok && super::wire::valid_id(model)
        }
        Provider::OpenAIRealtime => {
            !config.gemini_async_tools
                && config.translation.is_none()
                && !config.model.starts_with("gpt-live")
                && super::wire::valid_id(&config.model)
        }
        Provider::OpenAILive => {
            !config.gemini_async_tools
                && config.translation.is_none()
                && super::wire::valid_id(&config.model)
        }
    }
}

pub(super) enum Incoming {
    Json(Value),
    Closed(VoiceClose),
    Ignore,
}

pub(super) async fn handle_frame(
    socket: &mut Socket,
    provider: Provider,
    frame: Option<Result<Message, WsError>>,
) -> Result<Incoming, VoiceError> {
    let frame = frame
        .ok_or(VoiceError::Transport)?
        .map_err(|error| match error {
            WsError::Io(_)
            | WsError::ConnectionClosed
            | WsError::AlreadyClosed
            | WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => {
                VoiceError::Transport
            }
            _ => VoiceError::Protocol,
        })?;
    match frame {
        Message::Text(text) => serde_json::from_str(&text)
            .map(Incoming::Json)
            .map_err(|_| VoiceError::Protocol),
        Message::Binary(binary) if provider == Provider::GeminiLive => {
            serde_json::from_slice(&binary)
                .map(Incoming::Json)
                .map_err(|_| VoiceError::Protocol)
        }
        Message::Ping(_) | Message::Pong(_) => {
            timeout(WRITE_TIMEOUT, socket.flush())
                .await
                .map_err(|_| VoiceError::Timeout)?
                .map_err(|_| VoiceError::Transport)?;
            Ok(Incoming::Ignore)
        }
        Message::Close(close) => {
            let _ = timeout(WRITE_TIMEOUT, socket.flush()).await;
            match close.map(|frame| frame.code) {
                None | Some(CloseCode::Normal) => Ok(Incoming::Closed(VoiceClose::Provider)),
                Some(CloseCode::Away) => Ok(Incoming::Closed(VoiceClose::ProviderGoingAway)),
                _ => Err(VoiceError::Provider),
            }
        }
        _ => Err(VoiceError::Protocol),
    }
}

pub(super) async fn send_messages(
    socket: &mut Socket,
    outgoing: Vec<Value>,
) -> Result<(), VoiceError> {
    timeout(WRITE_TIMEOUT, async {
        for message in outgoing {
            socket
                .send(Message::Text(message.to_string().into()))
                .await
                .map_err(|_| VoiceError::Transport)?;
        }
        Ok(())
    })
    .await
    .map_err(|_| VoiceError::Timeout)?
}

pub(super) async fn close(socket: &mut Socket) -> Result<(), VoiceError> {
    timeout(
        CLOSE_TIMEOUT,
        socket.close(Some(CloseFrame {
            code: CloseCode::Normal,
            reason: "".into(),
        })),
    )
    .await
    .map_err(|_| VoiceError::Timeout)?
    .map_err(|_| VoiceError::Transport)
}

async fn run(
    mut socket: Socket,
    config: &VoiceConfig,
    protocol: &mut dyn Protocol,
    requests: &async_channel::Receiver<Request>,
    events: &Mutex<EventQueue>,
    wake: &async_channel::Sender<()>,
) -> Result<VoiceClose, VoiceError> {
    enum Source {
        Request(Result<Request, async_channel::RecvError>),
        Provider(Option<Result<Message, WsError>>),
    }
    loop {
        let source = futures_util::select! {
            request = requests.recv().fuse() => Source::Request(request),
            frame = socket.next().fuse() => Source::Provider(frame),
        };
        let mut actions = Actions::default();
        let mut reply = None;
        match source {
            Source::Request(Ok(request)) => {
                if request.reply.is_canceled() {
                    continue;
                }
                if matches!(request.command, VoiceCommand::Close) {
                    let mut close_actions = Actions::default();
                    if config.provider == Provider::OpenAILive {
                        let _ = protocol.command(VoiceCommand::Close, &mut close_actions);
                        let _ = send_messages(&mut socket, close_actions.outgoing).await;
                    }
                    let result = close(&mut socket).await;
                    let _ = request.reply.send(result);
                    return result.map(|()| VoiceClose::Client);
                }
                if let Err(error) = protocol.command(request.command, &mut actions) {
                    let _ = request.reply.send(Err(error));
                    if matches!(
                        error,
                        VoiceError::InvalidAudio | VoiceError::InvalidToolResult
                    ) {
                        continue;
                    }
                    return Err(error);
                }
                reply = Some(request.reply);
            }
            Source::Request(Err(_)) => {
                let _ = close(&mut socket).await;
                return Ok(VoiceClose::Client);
            }
            Source::Provider(frame) => {
                match handle_frame(&mut socket, config.provider, frame).await? {
                    Incoming::Json(message) => protocol.receive(config, &message, &mut actions)?,
                    Incoming::Closed(reason) => return Ok(reason),
                    Incoming::Ignore => continue,
                }
            }
        }
        if !actions.outgoing.is_empty() && !actions.events.is_empty() {
            let mut queue = events.lock().map_err(|_| VoiceError::Closed)?;
            for event in &actions.events {
                EventQueue::discard(&mut queue.events, event);
            }
        }
        let sent = send_messages(&mut socket, actions.outgoing).await;
        let published = sent.and_then(|()| {
            events
                .lock()
                .map_err(|_| VoiceError::Closed)?
                .append(actions.events)?;
            let _ = wake.try_send(());
            Ok(())
        });
        if let Some(reply) = reply {
            let _ = reply.send(published);
        }
        published?;
        if let Some(reason) = actions.ending {
            close(&mut socket).await?;
            return Ok(reason);
        }
    }
}
