use super::super::pcm::{decode_base64, encode_base64};
use super::{Command, Error, Event, emit};
use async_channel::{Receiver, Sender};
use compio::net::{TcpListener, TcpStream};
use compio::time::{sleep, sleep_until, timeout};
use compio_ws::WebSocketStream;
use compio_ws::tungstenite::{
    Message,
    handshake::server::{Callback, ErrorResponse, Request, Response},
    protocol::WebSocketConfig,
};
use futures_util::{FutureExt, future::Fuse, select_biased};
use serde::Deserialize;
use serde_json::json;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use url::{Position, Url};

const PLAY_RATE: usize = 24_000;
const INPUT_RATE: usize = 16_000;
const FRAME: usize = PLAY_RATE / 50;
const MAX_PLAYBACK: usize = 10 * PLAY_RATE;
const MAX_MESSAGE: usize = 48 * 1024;
const STALL: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(super) struct Playback {
    generation: u64,
    samples: VecDeque<i16>,
    next: Option<Instant>,
    draining: bool,
}

impl Playback {
    pub(super) fn batch(
        &mut self,
        first: Command,
        commands: &Receiver<Command>,
        admitted: bool,
    ) -> Result<bool, Error> {
        let queued = std::iter::from_fn(|| commands.try_recv().ok()).take(commands.len());
        let mut overflow = false;
        for command in std::iter::once(first).chain(queued) {
            let generation = match &command {
                Command::Leave => return Ok(true),
                Command::Clear { generation }
                | Command::Play { generation, .. }
                | Command::Drain { generation } => *generation,
            };
            if generation < self.generation {
                continue;
            }
            if generation > self.generation || matches!(command, Command::Clear { .. }) {
                self.samples.clear();
                self.generation = generation;
                self.draining = false;
                overflow = false;
            }
            if !admitted {
                continue;
            }
            match command {
                Command::Play { pcm, .. } => {
                    overflow |= pcm.len() > MAX_PLAYBACK - self.samples.len();
                    if !overflow {
                        self.samples.extend(pcm);
                    }
                }
                Command::Drain { .. } => self.draining = true,
                Command::Clear { .. } | Command::Leave => (),
            }
        }
        if overflow {
            return Err(Error::Backpressure);
        }
        Ok(false)
    }

    fn frame(&mut self, now: Instant) -> Message {
        let len = self.samples.len().min(FRAME);
        self.next = Some(now + Duration::from_secs_f64(len as f64 / PLAY_RATE as f64));
        let bytes = self
            .samples
            .drain(..len)
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>();
        Message::text(
            json!({
                "trigger":"realtime_audio.bot_output",
                "data":{"sample_rate":PLAY_RATE,"chunk":encode_base64(&bytes)}
            })
            .to_string(),
        )
    }
}

#[derive(Deserialize)]
struct Mixed<'a> {
    bot_id: &'a str,
    trigger: &'a str,
    #[serde(borrow)]
    data: Data<'a>,
}

#[derive(Deserialize)]
struct Data<'a> {
    sample_rate: usize,
    chunk: &'a str,
    timestamp_ms: f64,
}

pub(super) fn decode(text: &str, id: &str) -> Result<Vec<i16>, Error> {
    let frame: Mixed<'_> = serde_json::from_str(text).map_err(|_| Error::Audio)?;
    let data = frame.data;
    if frame.bot_id != id
        || frame.trigger != "realtime_audio.mixed"
        || data.sample_rate != INPUT_RATE
        || data.timestamp_ms < 0.0
        || data.chunk.is_empty()
        || data.chunk.len() > (INPUT_RATE * 2).div_ceil(3) * 4
    {
        return Err(Error::Audio);
    }
    let bytes = decode_base64(data.chunk).ok_or(Error::Audio)?;
    if !bytes.len().is_multiple_of(2)
        || bytes.len() > INPUT_RATE * 2
        || encode_base64(&bytes) != data.chunk
    {
        return Err(Error::Audio);
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect())
}

struct Authorize<'a>(&'a Url);

impl Callback for Authorize<'_> {
    fn on_request(self, request: &Request, response: Response) -> Result<Response, ErrorResponse> {
        let authority = &self.0[Position::BeforeHost..Position::AfterPort];
        if request.uri().path() == self.0.path()
            && request.uri().query().is_none()
            && request.uri().authority().is_none()
            && !request.headers().contains_key("origin")
            && request.headers().get_all("host").iter().count() == 1
            && request.headers()["host"] == authority
        {
            return Ok(response);
        }
        let mut rejection = ErrorResponse::new(None);
        *rejection.status_mut() = http::StatusCode::FORBIDDEN;
        Err(rejection)
    }
}

async fn accept(
    listener: TcpListener,
    callback: &Url,
) -> Result<WebSocketStream<TcpStream>, Error> {
    loop {
        let (stream, _) = listener.accept().await.map_err(|_| Error::Audio)?;
        stream.set_nodelay(true).map_err(|_| Error::Audio)?;
        let limits = WebSocketConfig::default()
            .read_buffer_size(8192)
            .write_buffer_size(0)
            .max_write_buffer_size(8192)
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let config = compio_ws::Config::from(limits).with_buffer_sizes(8192, 65536);
        let handshake =
            compio_ws::accept_hdr_with_config_async(stream, Authorize(callback), config);
        if let Ok(Ok(socket)) = timeout(Duration::from_secs(2), handshake).await {
            return Ok(socket);
        }
    }
}

pub(super) async fn serve(
    listener: TcpListener,
    callback: &Url,
    id: &str,
    admitted: Receiver<()>,
    commands: Receiver<Command>,
    events: &Sender<Event>,
    mut playback: Playback,
) -> Result<(), Error> {
    let mut admission = std::pin::pin!(admitted.recv().fuse());
    let mut connection = std::pin::pin!(accept(listener, callback).fuse());
    let mut deadline = std::pin::pin!(Fuse::terminated());
    let mut joined = false;
    let mut socket = loop {
        select_biased! {
            command = commands.recv().fuse() => {
                if playback.batch(command.map_err(|_| Error::Closed)?, &commands, false)? {
                    return Ok(());
                }
            },
            ready = admission => {
                ready.map_err(|_| Error::Closed)?;
                joined = true;
                deadline.as_mut().set(sleep(Duration::from_secs(30)).fuse());
            },
            _ = deadline => return Err(Error::Audio),
            socket = connection => break socket?,
        }
    };
    if joined {
        emit(events, Event::Admitted)?;
    }
    let mut last = Instant::now();
    let mut ping = false;
    loop {
        if commands.is_closed() {
            return Err(Error::Closed);
        }
        let heartbeat = last + Duration::from_secs(if ping { 30 } else { 15 });
        let wake = if playback.samples.is_empty() && !playback.draining {
            heartbeat
        } else {
            playback.next.unwrap_or_else(Instant::now).min(heartbeat)
        };
        let message = select_biased! {
            command = commands.recv().fuse() => {
                if playback.batch(command.map_err(|_| Error::Closed)?, &commands, joined)? {
                    return Ok(());
                }
                continue;
            },
            ready = admission => {
                ready.map_err(|_| Error::Closed)?;
                joined = true;
                emit(events, Event::Admitted)?;
                continue;
            },
            _ = sleep_until(wake).fuse() => {
                let now = Instant::now();
                if now >= heartbeat {
                    if ping { return Err(Error::Audio); }
                    ping = true;
                    Message::Ping(Default::default())
                } else if playback.samples.is_empty() {
                    playback.draining = false;
                    emit(events, Event::Drained { generation: playback.generation })?;
                    continue;
                } else {
                    playback.frame(now)
                }
            },
            frame = socket.read().fuse() => {
                last = Instant::now();
                ping = false;
                match frame.map_err(|_| Error::Audio)? {
                    Message::Text(text) if joined => emit(events, Event::Audio(decode(&text, id)?))?,
                    Message::Text(_) | Message::Ping(_) | Message::Pong(_) => {},
                    _ => return Err(Error::Audio),
                }
                continue;
            },
        };
        timeout(STALL, socket.send(message))
            .await
            .map_err(|_| Error::Backpressure)?
            .map_err(|_| Error::Audio)?;
    }
}
