use crate::{Error, Result, now_ms};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::ErrorKind,
    net::{TcpListener, TcpStream},
    time::Duration,
};
use tungstenite::{
    Message, WebSocket,
    handshake::server::{Callback, ErrorResponse, Request, Response},
    protocol::WebSocketConfig,
};

pub(super) fn nonce() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| Error::new("meet_random", "Cannot secure the Meet callback."))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

pub(super) fn route_error() -> Error {
    Error::new(
        "meet_callback",
        "Check callback TLS trust and the route from the Attendee worker to /yecho/ on the local listener.",
    )
}

pub(super) fn accept(
    listener: &TcpListener,
    path: &str,
    admit: &mut bool,
    cancel: &crate::Cancellation,
) -> Result<Option<WebSocket<TcpStream>>> {
    let stream = match listener.accept() {
        Ok((stream, addr)) if addr.ip().is_loopback() => stream,
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(None),
        Err(_) => return Err(route_error()),
    };
    stream.set_nonblocking(false).map_err(|_| route_error())?;
    let timeout = Some(Duration::from_millis(200));
    stream
        .set_read_timeout(timeout)
        .map_err(|_| route_error())?;
    stream
        .set_write_timeout(timeout)
        .map_err(|_| route_error())?;
    stream.set_nodelay(true).map_err(|_| route_error())?;
    let cfg = WebSocketConfig::default()
        .max_frame_size(Some(65536))
        .max_message_size(Some(65536))
        .write_buffer_size(0)
        .max_write_buffer_size(8192);
    let mut admission = false;
    let handshake = tungstenite::accept_hdr_with_config(
        stream,
        Route {
            path,
            admission: &mut admission,
            permitted: *admit,
        },
        Some(cfg),
    );
    let Ok(mut socket) = handshake else {
        return Ok(None);
    };
    cancel.check()?;
    if admission {
        *admit = false;
        socket
            .send(Message::text("yecho-1"))
            .map_err(|_| route_error())?;
        return Ok(None);
    }
    Ok(Some(socket))
}

struct Route<'a> {
    path: &'a str,
    admission: &'a mut bool,
    permitted: bool,
}

impl Callback for Route<'_> {
    fn on_request(
        self,
        req: &Request,
        res: Response,
    ) -> std::result::Result<Response, ErrorResponse> {
        let uri = req.uri();
        *self.admission = uri.path().strip_suffix("/admit") == Some(self.path);
        if ((uri.path() == self.path && !self.permitted) || (*self.admission && self.permitted))
            && uri.query().is_none()
            && uri.authority().is_none()
            && !req.headers().contains_key("origin")
        {
            Ok(res)
        } else {
            Err(tungstenite::http::Response::builder()
                .status(403)
                .body(None)
                .expect("fixed response"))
        }
    }
}

#[derive(Deserialize)]
struct MessageBody<'a> {
    bot_id: &'a str,
    trigger: &'a str,
    #[serde(default)]
    muted: bool,
    #[serde(borrow)]
    data: Option<Data<'a>>,
}

#[derive(Deserialize)]
struct Data<'a> {
    chunk: &'a str,
    sample_rate: u32,
    timestamp_ms: u64,
}

pub(super) enum Frame {
    Mixed(Vec<i16>, bool),
    Muted,
    Dropped,
}

fn invalid() -> Error {
    Error::new(
        "meet_frame",
        "Unexpected audio format or bot identity on the Meet callback.",
    )
}

pub(super) fn decode(text: &str, id: &str, since: u64) -> Result<Frame> {
    let message: MessageBody = serde_json::from_str(text).map_err(|_| invalid())?;
    if message.bot_id != id {
        return Err(invalid());
    }
    if message.trigger == "yecho.muted" {
        return Ok(Frame::Muted);
    }
    let data = message.data.ok_or_else(invalid)?;
    if message.trigger != "realtime_audio.mixed"
        || data.sample_rate != 16000
        || data.timestamp_ms > now_ms().saturating_add(1000)
    {
        return Err(invalid());
    }
    if data.timestamp_ms < since || now_ms().saturating_sub(data.timestamp_ms) > 1000 {
        return Ok(Frame::Dropped);
    }
    let bytes = STANDARD.decode(data.chunk).map_err(|_| invalid())?;
    if bytes.is_empty() || bytes.len() > 32000 || !bytes.len().is_multiple_of(2) {
        return Err(invalid());
    }
    Ok(Frame::Mixed(
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|x| i16::from_le_bytes(*x))
            .collect(),
        message.muted,
    ))
}

pub(super) fn output(pcm: &[i16], grant_expires: u64) -> Message {
    let deadline = grant_expires.min(now_ms().saturating_add(250));
    let bytes = pcm.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
    Message::text(json!({"trigger":"realtime_audio.bot_output","data":{"sample_rate":24000,"chunk":STANDARD.encode(bytes),"expires":deadline}}).to_string())
}
