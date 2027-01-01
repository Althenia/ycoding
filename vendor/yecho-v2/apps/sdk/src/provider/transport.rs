use super::{protocol, rejected, unsupported};
use crate::{
    Cancellation, Error, Profile, Result, Secret,
    attempt::{self, Guard},
    now_ms,
};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde_json::Value;
use std::{
    io::{ErrorKind, Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    sync::Arc,
    time::{Duration, Instant},
};
use tungstenite::{
    Message, WebSocket,
    handshake::{
        client::{Response, generate_key},
        derive_accept_key,
        machine::TryParse,
    },
    protocol::{Role, WebSocketConfig},
};
use ureq::http::{HeaderValue, Request};

const POLL: Duration = Duration::from_millis(40);
const CONNECT: Duration = Duration::from_secs(6);
const DEADLINE: Duration = Duration::from_secs(40);
const MAX_RESPONSE: usize = 10 * 1024 * 1024;

fn connection() -> Error {
    Error::new(
        "provider_transport",
        "The provider connection failed or timed out. Check for completed uploads before retrying",
    )
}

fn status(code: u16) -> Error {
    match code {
        401 | 403 => Error::new(
            "provider_access",
            "Check the API key, project permissions and voice access",
        ),
        404 => Error::new(
            "provider_missing",
            "Model, voice or consent not found for this account",
        ),
        410 => Error::new("provider_expired", "Provider resource expired"),
        429 => Error::new(
            "provider_limit",
            "Provider limit reached. Check quota and billing",
        ),
        500..=599 => Error::new(
            "provider_unavailable",
            "The provider is temporarily unavailable",
        ),
        _ => rejected(),
    }
}

#[derive(Clone)]
struct Permit {
    cancel: Cancellation,
    expires: Option<u64>,
}

impl Permit {
    fn check(&self) -> Result<()> {
        self.cancel.check()?;
        if self.expires.is_some_and(|t| t <= now_ms()) {
            return Err(Error::new("voice_inactive", "Voice authorization expired"));
        }
        Ok(())
    }
}

fn exchange(
    agent: &ureq::Agent,
    permit: &Permit,
    request: Request<Vec<u8>>,
    path: &str,
    inference: bool,
    google: bool,
) -> Result<Value> {
    let delete = request.method() == "DELETE";
    permit.check()?;
    let mut response = agent.run(request).map_err(|_| connection())?;
    if !response.status().is_success() {
        return Err(status(response.status().as_u16()));
    }
    let limit = if path == "interactions" {
        MAX_RESPONSE
    } else {
        1024 * 1024
    };
    let mut body = response
        .body_mut()
        .with_config()
        .limit(limit as u64)
        .reader();
    let mut chunk = [0; 16384];
    let mut data = Vec::new();
    loop {
        let n = body.read(&mut chunk).map_err(|_| connection())?;
        if inference {
            permit.check()?;
        }
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
    }
    if delete && data.is_empty() && google {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&data).map_err(|_| protocol())
}

fn dial(permit: &Permit, host: &str, port: u16) -> Result<TcpStream> {
    let (grant, host) = (permit.clone(), host.to_owned());
    attempt::run(
        || permit.check(),
        move || {
            let start = Instant::now();
            (host.as_str(), port)
                .to_socket_addrs()
                .ok()?
                .find_map(|address| {
                    let left = CONNECT.checked_sub(start.elapsed())?;
                    grant.check().ok()?;
                    TcpStream::connect_timeout(&address, left.min(Duration::from_secs(3))).ok()
                })
        },
    )?
    .ok_or_else(connection)
}

pub(super) struct Api {
    pub google: bool,
    permit: Permit,
    auth: (&'static str, HeaderValue),
    host: &'static str,
    agent: ureq::Agent,
}

impl Api {
    pub fn for_profile(p: &Profile, secret: &Secret, cancel: &Cancellation) -> Result<Self> {
        let mut api = Self::new(&p.provider, secret, cancel)?;
        api.permit.expires = p.expires_at_ms;
        Ok(api)
    }

    pub fn new(provider: &str, secret: &Secret, cancel: &Cancellation) -> Result<Self> {
        cancel.check()?;
        let raw = secret.expose();
        let invalid = || {
            Error::new(
                "provider_credential",
                "Set a valid API key for the selected account",
            )
        };
        if raw.is_empty() || raw.len() > 4096 || !raw.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid());
        }
        let (host, name, mut value) = match provider {
            "google" => (
                "generativelanguage.googleapis.com",
                "x-goog-api-key",
                HeaderValue::from_str(raw).map_err(|_| invalid())?,
            ),
            "openai" => (
                "api.openai.com",
                "authorization",
                HeaderValue::from_str(&format!("Bearer {raw}")).map_err(|_| invalid())?,
            ),
            _ => return Err(unsupported()),
        };
        value.set_sensitive(true);
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .https_only(true)
            .proxy(None)
            .http_status_as_error(false)
            .timeout_resolve(Some(CONNECT))
            .timeout_connect(Some(CONNECT))
            .timeout_global(Some(DEADLINE))
            .build()
            .into();
        Ok(Self {
            google: provider == "google",
            permit: Permit {
                cancel: cancel.clone(),
                expires: None,
            },
            auth: (name, value),
            host,
            agent,
        })
    }

    pub fn get(&self, path: &str) -> Result<Value> {
        self.request("GET", path, "application/json", Vec::new())
    }

    pub fn post(&self, path: &str, body: Value) -> Result<Value> {
        self.request(
            "POST",
            path,
            "application/json",
            serde_json::to_vec(&body).map_err(|_| protocol())?,
        )
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<Value> {
        let version = if self.google { "v1beta" } else { "v1" };
        let mut request = Request::builder()
            .method(method)
            .uri(format!("https://{}/{version}/{path}", self.host))
            .header(self.auth.0, self.auth.1.clone())
            .header("content-type", content_type);
        if path == "interactions" {
            request = request.header("Api-Revision", "2026-05-20")
        }
        let request = request.body(body).map_err(|_| protocol())?;
        self.permit.check()?;
        let request = if method == "GET" {
            self.agent
                .configure_request(request)
                .timeout_global(Some(Duration::from_secs(10)))
                .build()
        } else {
            request
        };
        let inference = method == "GET" || matches!(path, "responses" | "interactions");
        if !inference {
            return exchange(&self.agent, &self.permit, request, path, false, self.google);
        }
        let google = self.google;
        let (agent, permit, route) = (self.agent.clone(), self.permit.clone(), path.to_owned());
        let result = attempt::run(
            || self.permit.check(),
            move || exchange(&agent, &permit, request, &route, true, google),
        );
        if self.permit.check().is_err() {
            self.agent.clone().shutdown();
        }
        result?
    }

    pub fn socket(&self, path: &str) -> Result<Socket> {
        self.permit.check()?;
        let start = Instant::now();
        let tcp = dial(&self.permit, self.host, 443)?;
        self.upgrade(path, tcp, start)
    }

    fn upgrade(&self, path: &str, tcp: TcpStream, start: Instant) -> Result<Socket> {
        let permit = self.permit.clone();
        let guard = Guard::new(&tcp, move || permit.check())?;
        tcp.set_read_timeout(Some(CONNECT))
            .map_err(|_| connection())?;
        tcp.set_write_timeout(Some(CONNECT))
            .map_err(|_| connection())?;
        tcp.set_nodelay(true).map_err(|_| connection())?;
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| connection())?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let tls = ClientConnection::new(
            Arc::new(config),
            self.host.try_into().map_err(|_| connection())?,
        )
        .map_err(|_| connection())?;
        let mut stream = StreamOwned::new(tls, tcp);
        while stream.conn.is_handshaking() {
            self.permit.check()?;
            if start.elapsed() >= CONNECT * 2 {
                return Err(connection());
            }
            stream
                .conn
                .complete_io(&mut stream.sock)
                .map_err(|_| connection())?;
        }
        let key = generate_key();
        let accept = derive_accept_key(key.as_bytes());
        self.permit.check()?;
        let opening = zeroize::Zeroizing::new(format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n{}: {}\r\n\r\n",
            self.host,
            self.auth.0,
            self.auth.1.to_str().map_err(|_| protocol())?
        ));
        stream
            .write_all(opening.as_bytes())
            .and_then(|_| stream.flush())
            .map_err(|_| connection())?;
        let mut bytes = [0; 16384];
        let mut used = 0;
        let remaining = loop {
            self.permit.check()?;
            if start.elapsed() > CONNECT * 2 || used == bytes.len() {
                return Err(connection());
            }
            let read = stream.read(&mut bytes[used..]);
            self.permit.check()?;
            let n = read.map_err(|_| connection())?;
            if n == 0 {
                return Err(connection());
            }
            used += n;
            let Some((end, response)) =
                Response::try_parse(&bytes[..used]).map_err(|_| protocol())?
            else {
                continue;
            };
            if response.status() != 101 {
                return Err(status(response.status().as_u16()));
            }
            let get = |name: &str| response.headers().get(name).map(HeaderValue::as_bytes);
            if get("sec-websocket-accept") != Some(accept.as_bytes())
                || !get("upgrade").is_some_and(|v| v.eq_ignore_ascii_case(b"websocket"))
                || !get("connection").is_some_and(|v| {
                    v.split(|b| *b == b',')
                        .any(|token| token.trim_ascii().eq_ignore_ascii_case(b"upgrade"))
                })
                || get("sec-websocket-extensions").is_some()
                || get("sec-websocket-protocol").is_some()
            {
                return Err(protocol());
            }
            break bytes[end..used].to_vec();
        };
        stream
            .sock
            .set_read_timeout(Some(POLL))
            .map_err(|_| connection())?;
        stream
            .sock
            .set_write_timeout(Some(Duration::from_secs(1)))
            .map_err(|_| connection())?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(1024 * 1024))
            .max_frame_size(Some(1024 * 1024));
        let ws = WebSocket::from_partially_read(stream, remaining, Role::Client, Some(config));
        Ok(Socket {
            _guard: guard,
            ws,
            permit: self.permit.clone(),
            start,
            limit: DEADLINE,
            remaining: MAX_RESPONSE,
            streaming: false,
        })
    }
}

pub(super) struct Socket {
    _guard: Guard,
    ws: WebSocket<StreamOwned<ClientConnection, TcpStream>>,
    permit: Permit,
    start: Instant,
    limit: Duration,
    remaining: usize,
    streaming: bool,
}

impl Socket {
    fn check(&self) -> Result<()> {
        self.permit.check()?;
        if self.start.elapsed() >= self.limit {
            return Err(connection());
        }
        Ok(())
    }

    pub fn stream(&mut self, limit: Duration, pace: Duration) -> Result<()> {
        self.limit = limit;
        self.streaming = true;
        self.ws
            .get_ref()
            .sock
            .set_read_timeout(Some(pace))
            .map_err(|_| connection())
    }

    pub fn send(&mut self, data: Value) -> Result<()> {
        self.check()?;
        let sent = self.ws.send(Message::text(data.to_string()));
        self.check()?;
        sent.map_err(|_| connection())
    }

    pub fn poll(&mut self) -> Result<Option<Value>> {
        self.check()?;
        let read = self.ws.read();
        self.check()?;
        let message = match read {
            Ok(value) => value,
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                return Ok(None);
            }
            Err(_) => return Err(connection()),
        };
        match message {
            Message::Ping(_) | Message::Pong(_) => return Ok(None),
            Message::Text(_) | Message::Binary(_) => (),
            _ => return Err(connection()),
        }
        if !self.streaming {
            self.remaining = self
                .remaining
                .checked_sub(message.len())
                .ok_or_else(protocol)?;
        }
        let event: Value = serde_json::from_slice(&message.into_data()).map_err(|_| protocol())?;
        if event.get("error").is_some()
            || event["type"] == "error"
            || event.get("toolCall").is_some()
            || event["type"] == "session.delegation.created"
        {
            return Err(rejected());
        }
        Ok(Some(event))
    }

    pub fn next(&mut self) -> Result<Value> {
        loop {
            if let Some(event) = self.poll()? {
                return Ok(event);
            }
        }
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if self.permit.check().is_err() {
            let _ = self.ws.get_ref().sock.shutdown(Shutdown::Both);
        } else {
            let _ = self.ws.close(None);
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::{Api, Permit, dial};
    use crate::{
        Secret,
        attempt::{Guard, stall},
    };
    use std::{
        io::Write,
        net::{TcpListener, TcpStream},
        time::Duration,
    };

    #[test]
    fn cancelling_a_blackholed_stream_connection_returns_promptly() {
        let hole = stall::address();
        let (elapsed, code) = stall::cancelled_after(|cancel| {
            let permit = Permit {
                cancel: cancel.clone(),
                expires: None,
            };
            dial(&permit, &hole.address.ip().to_string(), hole.address.port())
                .err()
                .unwrap()
                .code
        });
        assert_eq!(code, "cancelled");
        assert!(elapsed < Duration::from_millis(250), "took {elapsed:?}");
    }

    #[test]
    fn cancelling_releases_a_write_the_peer_never_reads() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let _peer = listener.accept().unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let (elapsed, _) = stall::cancelled_after(|cancel| {
            let cancel = cancel.clone();
            let _guard = Guard::new(&stream, move || cancel.check()).unwrap();
            while stream.write_all(&[0; 65536]).is_ok() {}
            "closed"
        });
        assert!(elapsed < Duration::from_millis(250), "took {elapsed:?}");
    }

    #[test]
    fn cancelling_a_blackholed_request_returns_promptly() {
        let hole = stall::address();
        let key = Secret::new("unused".into());
        let (elapsed, code) = stall::cancelled_after(|cancel| {
            let mut api = Api::new("google", &key, cancel).unwrap();
            api.host = Box::leak(hole.address.to_string().into_boxed_str());
            api.get("models/unused").err().unwrap().code
        });
        assert_eq!(code, "cancelled");
        assert!(elapsed < Duration::from_millis(250), "took {elapsed:?}");
    }
}
