use bytes::{Buf, Bytes, BytesMut};
use compio::net::ToSocketAddrsAsync;
use compio_quic::{
    ClientBuilder, Connection, ConnectionError, Endpoint, EndpointConfig, RecvStream, SendStream,
    ServerBuilder,
};
use futures_channel::oneshot;
use futures_util::future::{Either, select, try_join};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{
        CryptoProvider, aws_lc_rs::default_provider, verify_tls12_signature, verify_tls13_signature,
    },
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use url::{Host, Url};
use web_transport_proto::{
    Capsule, CapsuleError, ConnectError, ConnectRequest, ConnectResponse, Frame, Settings,
    StreamUni, VarInt as ProtoVarInt, error_from_http3, error_to_http3, http::StatusCode,
};

use crate::{
    ALPN, LOCAL_PATH,
    transport::{TransportError, TransportRecvStream, TransportSendStream, TransportSession},
};

const H3_ALPN: &str = "h3";
const MAX_FRAME_SIZE: u64 = 65_536;
const MAX_FIELD_SECTION_SIZE: u64 = 16 * 1024;
const MAX_CAPSULE_BUFFER: usize = (MAX_FRAME_SIZE as usize) * 2;
const PENDING_INCOMING: usize = 16;
const MAX_PENDING_HANDSHAKES: usize = 64;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const DEMUX_HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const STREAM_QUEUE_CAP: usize = 128;
const REJECT_ACK_TIMEOUT: Duration = Duration::from_millis(200);
const MIN_CLOSE_GRACE: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, thiserror::Error)]
pub enum WtError {
    #[error("WebTransport session closed with code {0}: {1}")]
    Closed(u32, String),
    #[error("WebTransport stream reset with code {0}")]
    StreamReset(u32),
    #[error("WebTransport stream stopped with code {0}")]
    StreamStopped(u32),
    #[error("QUIC connection error: {0}")]
    Connection(#[from] ConnectionError),
    #[error("QUIC connect error: {0}")]
    Connect(String),
    #[error("stream closed")]
    ClosedStream,
    #[error("HTTP/3 settings error: {0}")]
    Settings(String),
    #[error("HTTP/3 CONNECT error: {0}")]
    HttpConnect(String),
    #[error("HTTP/3 CONNECT rejected with status {0}")]
    Status(u16),
    #[error("WebTransport subprotocol mismatch")]
    Subprotocol,
    #[error("WebTransport not supported by peer")]
    Unsupported,
    #[error("invalid address: {0}")]
    InvalidAddress(String),
    #[error("TLS configuration error: {0}")]
    Tls(String),
    #[error("I/O error: {0:?}")]
    Io(std::io::ErrorKind),
    #[error("WebTransport protocol error: {0}")]
    Protocol(String),
}

impl WtError {
    fn from_connection_error(error: ConnectionError) -> Self {
        match &error {
            ConnectionError::ApplicationClosed(close) => {
                match error_from_http3(close.error_code.into_inner()) {
                    Some(code) => {
                        Self::Closed(code, String::from_utf8_lossy(&close.reason).into_owned())
                    }
                    None => Self::Connection(error),
                }
            }
            _ => Self::Connection(error),
        }
    }
}

impl TransportError for WtError {
    fn session_error(&self) -> Option<(u32, String)> {
        match self {
            Self::Closed(code, reason) => Some((*code, reason.clone())),
            Self::Connection(ConnectionError::ApplicationClosed(close)) => {
                error_from_http3(close.error_code.into_inner())
                    .map(|code| (code, String::from_utf8_lossy(&close.reason).into_owned()))
            }
            _ => None,
        }
    }

    fn stream_error(&self) -> Option<u32> {
        match self {
            Self::StreamReset(code) | Self::StreamStopped(code) => Some(*code),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct CloseReason {
    reason: OnceLock<WtError>,
    done_tx: see::sync::Sender<Option<WtError>>,
    done_rx: see::sync::Receiver<Option<WtError>>,
    peer_closed_tx: see::sync::Sender<bool>,
    peer_closed_rx: see::sync::Receiver<bool>,
}

impl CloseReason {
    fn new() -> Self {
        let (done_tx, done_rx) = see::sync::channel(None);
        let (peer_closed_tx, peer_closed_rx) = see::sync::channel(false);
        Self {
            reason: OnceLock::new(),
            done_tx,
            done_rx,
            peer_closed_tx,
            peer_closed_rx,
        }
    }

    fn set_reason(&self, error: WtError) -> bool {
        self.reason.set(error).is_ok()
    }

    fn reason(&self) -> Option<WtError> {
        self.reason.get().cloned()
    }

    fn mark_peer_closed(&self) {
        let _ = self.peer_closed_tx.send_replace(true);
    }

    fn mark_done(&self, error: WtError) {
        let _ = self.done_tx.send_if_modified(|current| {
            if current.is_some() {
                return false;
            }
            *current = Some(error);
            true
        });
    }

    async fn wait_peer_closed(&self) {
        let mut rx = self.peer_closed_rx.clone();
        loop {
            let closed = *rx.borrow_and_update();
            if closed {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    async fn wait_done(&self) -> WtError {
        let mut rx = self.done_rx.clone();
        loop {
            let current = rx.borrow_and_update().clone();
            if let Some(error) = current {
                return error;
            }
            if rx.changed().await.is_err() {
                return self
                    .reason()
                    .unwrap_or(WtError::Connection(ConnectionError::LocallyClosed));
            }
        }
    }

    fn resolve_conn_error(&self, error: ConnectionError) -> WtError {
        if let Some(reason) = self.reason() {
            return reason;
        }
        WtError::from_connection_error(error)
    }

    fn map_write_error(&self, error: compio_quic::WriteError) -> WtError {
        match error {
            compio_quic::WriteError::Stopped(code) => match error_from_http3(code.into_inner()) {
                Some(wt_code) => WtError::StreamStopped(wt_code),
                None => WtError::Protocol(format!("invalid STOP_SENDING code: {code}")),
            },
            compio_quic::WriteError::ConnectionLost(conn_err) => self.resolve_conn_error(conn_err),
            compio_quic::WriteError::ClosedStream => WtError::ClosedStream,
            compio_quic::WriteError::ZeroRttRejected => {
                WtError::Protocol("0-RTT rejected".to_owned())
            }
        }
    }

    fn map_read_error(&self, error: compio_quic::ReadError) -> WtError {
        match error {
            compio_quic::ReadError::Reset(code) => match error_from_http3(code.into_inner()) {
                Some(wt_code) => WtError::StreamReset(wt_code),
                None => WtError::Protocol(format!("invalid RESET_STREAM code: {code}")),
            },
            compio_quic::ReadError::ConnectionLost(conn_err) => self.resolve_conn_error(conn_err),
            compio_quic::ReadError::ClosedStream => WtError::ClosedStream,
            compio_quic::ReadError::IllegalOrderedRead => {
                WtError::Protocol("illegal ordered read".to_owned())
            }
            compio_quic::ReadError::ZeroRttRejected => {
                WtError::Protocol("0-RTT rejected".to_owned())
            }
        }
    }
}

struct H3Control {
    control_send: SendStream,
    control_recv: RecvStream,
    qpack_encoder: Option<RecvStream>,
    qpack_decoder: Option<RecvStream>,
}

struct HandshakeGuard(Arc<AtomicUsize>);

impl Drop for HandshakeGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct WtListener {
    requests: async_channel::Receiver<WtIncoming>,
    port: u16,
    certificates: Vec<String>,
    task: Option<compio::runtime::JoinHandle<()>>,
}

impl WtListener {
    pub fn bind(address: IpAddr) -> Result<Self, WtError> {
        let (certificate, key) = generate_certificate()?;
        let digest = sha256_hex(&certificate);
        let provider = Arc::new(default_provider());
        let server_tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|error| WtError::Tls(error.to_string()))?
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)
            .map_err(|error| WtError::Tls(error.to_string()))?;
        let server_config = ServerBuilder::new_with_rustls_server_config(server_tls)
            .with_alpn_protocols(&[H3_ALPN])
            .build();
        let std_socket = std::net::UdpSocket::bind(SocketAddr::new(address, 0))
            .map_err(|error| WtError::Io(error.kind()))?;
        let udp_socket = compio::net::UdpSocket::from_std(std_socket)
            .map_err(|error| WtError::Io(error.kind()))?;
        let endpoint = Endpoint::new(
            udp_socket,
            EndpointConfig::default(),
            Some(server_config),
            None,
        )
        .map_err(|error| WtError::Io(error.kind()))?;
        let port = endpoint
            .local_addr()
            .map_err(|error| WtError::Io(error.kind()))?
            .port();
        let (pending, requests) = async_channel::bounded(PENDING_INCOMING);
        let pending_handshakes = Arc::new(AtomicUsize::new(0));
        let task = compio::runtime::spawn(async move {
            while let Some(incoming) = endpoint.wait_incoming().await {
                if pending_handshakes
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                        (count < MAX_PENDING_HANDSHAKES).then_some(count + 1)
                    })
                    .is_err()
                {
                    continue;
                }
                let pending = pending.clone();
                let guard = HandshakeGuard(pending_handshakes.clone());
                compio::runtime::spawn(async move {
                    let _guard = guard;
                    let Ok(Ok(request)) = compio::time::timeout(HANDSHAKE_TIMEOUT, async {
                        let conn = incoming.await?;
                        accept_incoming(conn).await
                    })
                    .await
                    else {
                        return;
                    };
                    let _ = pending.send(request).await;
                })
                .detach();
            }
        });
        Ok(Self {
            requests,
            port,
            certificates: vec![digest],
            task: Some(task),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn certificate_sha256(&self) -> &[String] {
        &self.certificates
    }

    pub async fn accept(&mut self) -> Option<WtIncoming> {
        self.requests.recv().await.ok()
    }
}

impl Drop for WtListener {
    fn drop(&mut self) {
        let _ = self.task.take();
    }
}

pub struct WtIncoming {
    conn: Connection,
    h3: H3Control,
    connect_send: SendStream,
    connect_recv: RecvStream,
    request: ConnectRequest,
}

impl WtIncoming {
    pub fn url(&self) -> &Url {
        &self.request.url
    }

    pub fn protocols(&self) -> &[String] {
        &self.request.protocols
    }

    pub async fn accept(self) -> Result<WtSession, WtError> {
        if self.request.url.path() != LOCAL_PATH {
            let _ = self.reject(StatusCode::NOT_FOUND.as_u16()).await;
            return Err(WtError::Status(StatusCode::NOT_FOUND.as_u16()));
        }
        if !self
            .request
            .protocols
            .iter()
            .any(|protocol| protocol == ALPN)
        {
            let _ = self.reject(StatusCode::BAD_REQUEST.as_u16()).await;
            return Err(WtError::Subprotocol);
        }
        let mut send = self.connect_send;
        let response = ConnectResponse::OK.with_protocol(ALPN);
        let mut encoded = BytesMut::new();
        response
            .encode(&mut encoded)
            .map_err(|error| WtError::HttpConnect(error.to_string()))?;
        write_all_bytes(&mut send, encoded.freeze())
            .await
            .map_err(map_handshake_write_error)?;
        let session_id = ProtoVarInt::try_from(u64::from(send.id()))
            .map_err(|_| WtError::Protocol("invalid CONNECT stream ID".to_owned()))?;
        Ok(WtSession::new(
            self.conn,
            self.h3,
            send,
            self.connect_recv,
            session_id,
            self.request.url,
            response.protocol,
        ))
    }

    pub async fn reject(mut self, status: u16) -> Result<(), WtError> {
        let status = StatusCode::from_u16(status)
            .map_err(|_| WtError::HttpConnect(format!("invalid HTTP status {status}")))?;
        let response = ConnectResponse::new(status);
        let mut encoded = BytesMut::new();
        response
            .encode(&mut encoded)
            .map_err(|error| WtError::HttpConnect(error.to_string()))?;
        write_all_bytes(&mut self.connect_send, encoded.freeze())
            .await
            .map_err(map_handshake_write_error)?;
        let _ = self.connect_send.finish();
        let _ = compio::time::timeout(REJECT_ACK_TIMEOUT, self.connect_send.stopped()).await;
        Ok(())
    }
}

pub async fn dial_session(
    url: Url,
    certificate_sha256: Vec<[u8; 32]>,
) -> Result<WtSession, WtError> {
    let port = url.port().unwrap_or(443);
    let (host, remote) = match url
        .host()
        .ok_or_else(|| WtError::InvalidAddress("missing host".to_owned()))?
    {
        Host::Domain(domain) => {
            let domain = domain.to_owned();
            let mut addrs = (domain.as_str(), port)
                .to_socket_addrs_async()
                .await
                .map_err(|error| WtError::Io(error.kind()))?;
            let remote = addrs
                .next()
                .ok_or_else(|| WtError::InvalidAddress(domain.clone()))?;
            (domain, remote)
        }
        Host::Ipv4(ipv4) => (ipv4.to_string(), SocketAddr::new(IpAddr::V4(ipv4), port)),
        Host::Ipv6(ipv6) => (ipv6.to_string(), SocketAddr::new(IpAddr::V6(ipv6), port)),
    };

    let provider = Arc::new(default_provider());
    let client_tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| WtError::Tls(error.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedCertVerifier {
            provider,
            certificate_sha256,
        }))
        .with_no_client_auth();

    let bind_addr = if remote.is_ipv6() {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
    } else {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
    };
    let endpoint = ClientBuilder::new_with_rustls_client_config(client_tls)
        .with_alpn_protocols(&[H3_ALPN])
        .bind(bind_addr)
        .await
        .map_err(|error| WtError::Io(error.kind()))?;
    let conn = endpoint
        .connect(remote, &host, None)
        .map_err(|error| WtError::Connect(error.to_string()))?
        .await?;

    let h3 = exchange_settings(&conn).await?;

    let (mut connect_send, mut connect_recv) = conn.open_bi_wait().await?;
    let request = ConnectRequest::new(url.clone()).with_protocol(ALPN);
    let mut encoded = BytesMut::new();
    request
        .encode(&mut encoded)
        .map_err(|error| WtError::HttpConnect(error.to_string()))?;
    write_all_bytes(&mut connect_send, encoded.freeze())
        .await
        .map_err(map_handshake_write_error)?;

    let response_wire = read_headers_frame_wire(&mut connect_recv).await?;
    let response =
        ConnectResponse::decode(&mut response_wire.as_slice()).map_err(|error| match error {
            ConnectError::WrongStatus(Some(status)) | ConnectError::ErrorStatus(status) => {
                WtError::Status(status.as_u16())
            }
            other => WtError::HttpConnect(other.to_string()),
        })?;
    if response.status != StatusCode::OK {
        return Err(WtError::Status(response.status.as_u16()));
    }
    if response.protocol.as_deref() != Some(ALPN) {
        return Err(WtError::Subprotocol);
    }
    let session_id = ProtoVarInt::try_from(u64::from(connect_send.id()))
        .map_err(|_| WtError::Protocol("invalid CONNECT stream ID".to_owned()))?;
    Ok(WtSession::new(
        conn,
        h3,
        connect_send,
        connect_recv,
        session_id,
        url,
        response.protocol,
    ))
}

#[derive(Clone, Debug)]
pub struct WtSession {
    inner: Arc<WtSessionInner>,
}

#[derive(Debug)]
struct WtSessionInner {
    conn: Connection,
    header_uni: Bytes,
    header_bi: Bytes,
    uni_rx: async_channel::Receiver<WtRecvStream>,
    bi_rx: async_channel::Receiver<(WtSendStream, WtRecvStream)>,
    close: Arc<CloseReason>,
    close_cmd: Mutex<Option<oneshot::Sender<(u32, String)>>>,
    url: Url,
    protocol: Option<String>,
}

impl Drop for WtSessionInner {
    fn drop(&mut self) {
        let _ = self.close_cmd.lock().unwrap().take();
        if self.close.reason().is_none() && self.conn.close_reason().is_none() {
            self.conn.close(compio_quic::VarInt::from_u32(0), b"");
        }
    }
}

impl WtSession {
    fn new(
        conn: Connection,
        h3: H3Control,
        connect_send: SendStream,
        connect_recv: RecvStream,
        session_id: ProtoVarInt,
        url: Url,
        protocol: Option<String>,
    ) -> Self {
        let mut header_uni = BytesMut::new();
        StreamUni::WEBTRANSPORT.encode(&mut header_uni);
        session_id.encode(&mut header_uni);

        let mut header_bi = BytesMut::new();
        Frame::WEBTRANSPORT.encode(&mut header_bi);
        session_id.encode(&mut header_bi);

        let close = Arc::new(CloseReason::new());
        let (close_cmd_tx, close_cmd_rx) = oneshot::channel();
        let (uni_tx, uni_rx) = async_channel::bounded(STREAM_QUEUE_CAP);
        let (bi_tx, bi_rx) = async_channel::bounded(STREAM_QUEUE_CAP);

        compio::runtime::spawn(run_connect_recv(conn.clone(), connect_recv, close.clone()))
            .detach();
        compio::runtime::spawn(run_close_task(
            conn.clone(),
            close.clone(),
            connect_send,
            h3,
            close_cmd_rx,
        ))
        .detach();
        compio::runtime::spawn(run_uni_demux(
            conn.clone(),
            session_id,
            close.clone(),
            uni_tx,
        ))
        .detach();
        compio::runtime::spawn(run_bi_demux(conn.clone(), session_id, close.clone(), bi_tx))
            .detach();

        Self {
            inner: Arc::new(WtSessionInner {
                conn,
                header_uni: header_uni.freeze(),
                header_bi: header_bi.freeze(),
                uni_rx,
                bi_rx,
                close,
                close_cmd: Mutex::new(Some(close_cmd_tx)),
                url,
                protocol,
            }),
        }
    }

    pub fn url(&self) -> &Url {
        &self.inner.url
    }

    pub fn protocol(&self) -> Option<&str> {
        self.inner.protocol.as_deref()
    }
}

impl TransportSession for WtSession {
    type SendStream = WtSendStream;
    type RecvStream = WtRecvStream;
    type Error = WtError;

    async fn open_bi(&self) -> Result<(Self::SendStream, Self::RecvStream), Self::Error> {
        let (mut send, recv) = self
            .inner
            .conn
            .open_bi_wait()
            .await
            .map_err(|error| self.inner.close.resolve_conn_error(error))?;
        let _ = send.set_priority(i32::MAX);
        write_all_bytes(&mut send, self.inner.header_bi.clone())
            .await
            .map_err(|error| self.inner.close.map_write_error(error))?;
        let _ = send.set_priority(0);
        Ok((
            WtSendStream::new(send, self.inner.close.clone()),
            WtRecvStream::new(recv, self.inner.close.clone()),
        ))
    }

    async fn open_uni(&self) -> Result<Self::SendStream, Self::Error> {
        let mut send = self
            .inner
            .conn
            .open_uni_wait()
            .await
            .map_err(|error| self.inner.close.resolve_conn_error(error))?;
        let _ = send.set_priority(i32::MAX);
        write_all_bytes(&mut send, self.inner.header_uni.clone())
            .await
            .map_err(|error| self.inner.close.map_write_error(error))?;
        let _ = send.set_priority(0);
        Ok(WtSendStream::new(send, self.inner.close.clone()))
    }

    async fn accept_bi(&self) -> Result<(Self::SendStream, Self::RecvStream), Self::Error> {
        match self.inner.bi_rx.recv().await {
            Ok(streams) => Ok(streams),
            Err(_) => Err(self.closed().await),
        }
    }

    async fn accept_uni(&self) -> Result<Self::RecvStream, Self::Error> {
        match self.inner.uni_rx.recv().await {
            Ok(stream) => Ok(stream),
            Err(_) => Err(self.closed().await),
        }
    }

    fn close(&self, code: u32, reason: &str) {
        if let Some(conn_err) = self.inner.conn.close_reason() {
            let err = self.inner.close.resolve_conn_error(conn_err);
            if self.inner.close.set_reason(err.clone()) {
                self.inner.close.mark_done(err);
            }
            return;
        }
        let local_err = WtError::Connection(ConnectionError::LocallyClosed);
        if !self.inner.close.set_reason(local_err.clone()) {
            return;
        }
        if let Some(tx) = self.inner.close_cmd.lock().unwrap().take() {
            if tx.send((code, reason.to_owned())).is_err() {
                if self.inner.conn.close_reason().is_none() {
                    self.inner.conn.close(http3_varint(code), reason.as_bytes());
                }
                self.inner.close.mark_done(local_err);
            }
        } else {
            self.inner.close.mark_done(local_err);
        }
    }

    async fn closed(&self) -> Self::Error {
        self.inner.close.wait_done().await
    }
}

#[derive(Debug)]
pub struct WtSendStream {
    stream: SendStream,
    close: Arc<CloseReason>,
}

impl WtSendStream {
    fn new(stream: SendStream, close: Arc<CloseReason>) -> Self {
        Self { stream, close }
    }
}

impl TransportSendStream for WtSendStream {
    type Error = WtError;

    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut chunks = [Bytes::copy_from_slice(buf)];
        let written = self
            .stream
            .write_chunks(&mut chunks)
            .await
            .map_err(|error| self.close.map_write_error(error))?;
        Ok(written.bytes)
    }

    async fn write_buf<B: Buf + Send>(&mut self, buf: &mut B) -> Result<usize, Self::Error> {
        let size = buf.chunk().len();
        if size == 0 {
            return Ok(0);
        }
        let chunk = buf.copy_to_bytes(size);
        write_all_bytes(&mut self.stream, chunk)
            .await
            .map_err(|error| self.close.map_write_error(error))?;
        Ok(size)
    }

    fn set_priority(&mut self, order: u8) {
        let _ = self.stream.set_priority(i32::from(order));
    }

    fn finish(&mut self) -> Result<(), Self::Error> {
        self.stream.finish().map_err(|_| WtError::ClosedStream)
    }

    fn reset(&mut self, code: u32) {
        let _ = self.stream.reset(http3_varint(code));
    }

    async fn closed(&mut self) -> Result<(), Self::Error> {
        match self.stream.stopped().await {
            Ok(None) => Ok(()),
            Ok(Some(code)) => match error_from_http3(code.into_inner()) {
                Some(wt_code) => Err(WtError::StreamStopped(wt_code)),
                None => Err(WtError::Protocol(format!(
                    "invalid STOP_SENDING code: {code}"
                ))),
            },
            Err(compio_quic::StoppedError::ConnectionLost(conn_err)) => {
                Err(self.close.resolve_conn_error(conn_err))
            }
            Err(compio_quic::StoppedError::ZeroRttRejected) => {
                Err(WtError::Protocol("0-RTT rejected".to_owned()))
            }
        }
    }
}

#[derive(Debug)]
pub struct WtRecvStream {
    stream: RecvStream,
    close: Arc<CloseReason>,
}

impl WtRecvStream {
    fn new(stream: RecvStream, close: Arc<CloseReason>) -> Self {
        Self { stream, close }
    }
}

impl TransportRecvStream for WtRecvStream {
    type Error = WtError;

    async fn read_chunk(&mut self, max: usize) -> Result<Option<Bytes>, Self::Error> {
        self.stream
            .read_chunk(max, true)
            .await
            .map(|chunk| chunk.map(|chunk| chunk.bytes))
            .map_err(|error| self.close.map_read_error(error))
    }

    fn stop(&mut self, code: u32) {
        let _ = self.stream.stop(http3_varint(code));
    }

    async fn closed(&mut self) -> Result<(), Self::Error> {
        match self.stream.received_reset().await {
            Ok(None) => Ok(()),
            Ok(Some(code)) => match error_from_http3(code.into_inner()) {
                Some(wt_code) => Err(WtError::StreamReset(wt_code)),
                None => Err(WtError::Protocol(format!(
                    "invalid RESET_STREAM code: {code}"
                ))),
            },
            Err(compio_quic::ResetError::ConnectionLost(conn_err)) => {
                Err(self.close.resolve_conn_error(conn_err))
            }
            Err(compio_quic::ResetError::ZeroRttRejected) => {
                Err(WtError::Protocol("0-RTT rejected".to_owned()))
            }
        }
    }
}

enum ExactReadError {
    UnexpectedEof,
    Read(compio_quic::ReadError),
}

impl From<compio_quic::ReadError> for ExactReadError {
    fn from(error: compio_quic::ReadError) -> Self {
        Self::Read(error)
    }
}

enum ConnectEnd {
    Capsule(u32, String),
    Eof,
    ConnectionLost(ConnectionError),
    Reset(compio_quic::VarInt),
    Protocol(String),
}

async fn accept_incoming(conn: Connection) -> Result<WtIncoming, WtError> {
    let h3 = exchange_settings(&conn).await?;
    let (connect_send, mut connect_recv) = conn.accept_bi().await?;
    let wire = read_headers_frame_wire(&mut connect_recv).await?;
    let request = ConnectRequest::decode(&mut wire.as_slice())
        .map_err(|error| WtError::HttpConnect(error.to_string()))?;
    Ok(WtIncoming {
        conn,
        h3,
        connect_send,
        connect_recv,
        request,
    })
}

async fn exchange_settings(conn: &Connection) -> Result<H3Control, WtError> {
    let send_fut = async {
        let mut settings = Settings::default();
        settings.enable_webtransport(1);
        let mut encoded = BytesMut::new();
        settings.encode(&mut encoded);
        let mut send = conn.open_uni_wait().await?;
        write_all_bytes(&mut send, encoded.freeze())
            .await
            .map_err(map_handshake_write_error)?;
        Ok::<_, WtError>(send)
    };

    let recv_fut = async {
        let mut qpack_encoder = None;
        let mut qpack_decoder = None;
        loop {
            let mut recv = conn.accept_uni().await?;
            let stream_type = StreamUni(
                read_varint(&mut recv)
                    .await
                    .map_err(map_settings_read_error)?,
            );
            match stream_type {
                StreamUni::CONTROL => {
                    let wire = read_settings_frame_wire(&mut recv).await?;
                    let settings = Settings::decode(&mut wire.as_slice())
                        .map_err(|error| WtError::Settings(error.to_string()))?;
                    if settings.supports_webtransport() == 0 {
                        return Err(WtError::Unsupported);
                    }
                    return Ok::<_, WtError>((recv, qpack_encoder, qpack_decoder));
                }
                StreamUni::QPACK_ENCODER => {
                    qpack_encoder = Some(recv);
                }
                StreamUni::QPACK_DECODER => {
                    qpack_decoder = Some(recv);
                }
                other if other.is_grease() => {}
                other => {
                    return Err(WtError::Settings(format!(
                        "unexpected unidirectional stream type {other:?}"
                    )));
                }
            }
        }
    };

    let (control_send, (control_recv, qpack_encoder, qpack_decoder)) =
        try_join(send_fut, recv_fut).await?;

    Ok(H3Control {
        control_send,
        control_recv,
        qpack_encoder,
        qpack_decoder,
    })
}

async fn read_settings_frame_wire(recv: &mut RecvStream) -> Result<Vec<u8>, WtError> {
    loop {
        let frame_type = Frame(read_varint(recv).await.map_err(map_settings_read_error)?);
        let frame_len = read_varint(recv)
            .await
            .map_err(map_settings_read_error)?
            .into_inner();
        if frame_len > MAX_FRAME_SIZE {
            return Err(WtError::Settings("SETTINGS frame too large".to_owned()));
        }
        if frame_type.is_grease() {
            skip_exact(recv, frame_len)
                .await
                .map_err(map_settings_read_error)?;
            continue;
        }
        if frame_type != Frame::SETTINGS {
            return Err(WtError::Settings(format!(
                "unexpected frame {frame_type:?}"
            )));
        }
        let payload = read_vec_exact(recv, frame_len as usize)
            .await
            .map_err(map_settings_read_error)?;
        let mut wire = Vec::with_capacity(16 + payload.len());
        StreamUni::CONTROL.encode(&mut wire);
        Frame::SETTINGS.encode(&mut wire);
        ProtoVarInt::from_u32(payload.len() as u32).encode(&mut wire);
        wire.extend_from_slice(&payload);
        return Ok(wire);
    }
}

async fn read_headers_frame_wire(recv: &mut RecvStream) -> Result<Vec<u8>, WtError> {
    loop {
        let frame_type = Frame(read_varint(recv).await.map_err(map_connect_read_error)?);
        let frame_len = read_varint(recv)
            .await
            .map_err(map_connect_read_error)?
            .into_inner();
        if frame_type == Frame::HEADERS && frame_len > MAX_FIELD_SECTION_SIZE {
            return Err(WtError::HttpConnect("field section too large".to_owned()));
        }
        if frame_len > MAX_FRAME_SIZE {
            return Err(WtError::HttpConnect("frame too large".to_owned()));
        }
        if frame_type.is_grease() {
            skip_exact(recv, frame_len)
                .await
                .map_err(map_connect_read_error)?;
            continue;
        }
        if frame_type != Frame::HEADERS {
            return Err(WtError::HttpConnect(format!(
                "unexpected frame {frame_type:?}"
            )));
        }
        let payload = read_vec_exact(recv, frame_len as usize)
            .await
            .map_err(map_connect_read_error)?;
        let mut wire = Vec::with_capacity(16 + payload.len());
        Frame::HEADERS.encode(&mut wire);
        ProtoVarInt::from_u32(payload.len() as u32).encode(&mut wire);
        wire.extend_from_slice(&payload);
        return Ok(wire);
    }
}

async fn run_connect_recv(conn: Connection, recv: RecvStream, close: Arc<CloseReason>) {
    match read_connect_capsules(recv).await {
        ConnectEnd::Capsule(code, reason) => {
            let err = WtError::Closed(code, reason.clone());
            let won = close.set_reason(err.clone());
            close.mark_peer_closed();
            if won {
                conn.close(http3_varint(code), reason.as_bytes());
                close.mark_done(err);
            }
        }
        ConnectEnd::Eof => {
            let err = conn
                .close_reason()
                .map(WtError::from_connection_error)
                .unwrap_or(WtError::Connection(ConnectionError::LocallyClosed));
            let won = close.set_reason(err.clone());
            close.mark_peer_closed();
            if won {
                if conn.close_reason().is_none() {
                    conn.close(http3_varint(0), b"");
                }
                close.mark_done(err);
            }
        }
        ConnectEnd::ConnectionLost(conn_err) => {
            let err = WtError::from_connection_error(conn_err);
            let won = close.set_reason(err.clone());
            close.mark_peer_closed();
            if won {
                close.mark_done(err);
            }
        }
        ConnectEnd::Reset(code) => {
            let err = match error_from_http3(code.into_inner()) {
                Some(wt_code) => WtError::Closed(wt_code, String::new()),
                None => WtError::Protocol(format!("CONNECT stream reset: {code}")),
            };
            let won = close.set_reason(err.clone());
            close.mark_peer_closed();
            if won {
                if conn.close_reason().is_none() {
                    conn.close(code, b"");
                }
                close.mark_done(err);
            }
        }
        ConnectEnd::Protocol(message) => {
            let err = WtError::Protocol(message);
            let won = close.set_reason(err.clone());
            close.mark_peer_closed();
            if won {
                if conn.close_reason().is_none() {
                    conn.close(http3_varint(0), b"");
                }
                close.mark_done(err);
            }
        }
    }
}

async fn read_connect_capsules(mut recv: RecvStream) -> ConnectEnd {
    let mut buf = BytesMut::new();
    loop {
        if !buf.is_empty() {
            let mut slice = &buf[..];
            match Capsule::decode(&mut slice) {
                Ok(Capsule::CloseWebTransportSession { code, reason }) => {
                    let consumed = buf.len() - slice.len();
                    buf.advance(consumed);
                    return ConnectEnd::Capsule(code, reason);
                }
                Ok(Capsule::Grease { .. } | Capsule::Unknown { .. }) => {
                    let consumed = buf.len() - slice.len();
                    buf.advance(consumed);
                    continue;
                }
                Err(CapsuleError::UnexpectedEnd | CapsuleError::VarInt(_)) => {}
                Err(error) => return ConnectEnd::Protocol(error.to_string()),
            }
        }

        let frame_type = match read_varint_optional(&mut recv).await {
            Ok(Some(value)) => Frame(value),
            Ok(None) => return ConnectEnd::Eof,
            Err(error) => return map_connect_end_error(error),
        };
        let frame_len = match read_varint(&mut recv).await {
            Ok(value) => value.into_inner(),
            Err(error) => return map_connect_end_error(error),
        };
        if frame_len > MAX_FRAME_SIZE {
            return ConnectEnd::Protocol("CONNECT frame too large".to_owned());
        }
        if frame_type != Frame::DATA {
            if let Err(error) = skip_exact(&mut recv, frame_len).await {
                return map_connect_end_error(error);
            }
            continue;
        }
        if frame_len > 0 {
            if buf.len().saturating_add(frame_len as usize) > MAX_CAPSULE_BUFFER {
                return ConnectEnd::Protocol("CONNECT capsule buffer exceeded".to_owned());
            }
            if let Err(error) = read_exact_into(&mut recv, &mut buf, frame_len as usize).await {
                return map_connect_end_error(error);
            }
        }
    }
}

fn map_connect_end_error(error: ExactReadError) -> ConnectEnd {
    match error {
        ExactReadError::UnexpectedEof => ConnectEnd::Eof,
        ExactReadError::Read(compio_quic::ReadError::ConnectionLost(conn_err)) => {
            ConnectEnd::ConnectionLost(conn_err)
        }
        ExactReadError::Read(compio_quic::ReadError::Reset(code)) => ConnectEnd::Reset(code),
        ExactReadError::Read(other) => ConnectEnd::Protocol(other.to_string()),
    }
}

async fn run_close_task(
    conn: Connection,
    close: Arc<CloseReason>,
    mut connect_send: SendStream,
    h3: H3Control,
    close_cmd_rx: oneshot::Receiver<(u32, String)>,
) {
    let H3Control {
        control_send,
        control_recv,
        qpack_encoder,
        qpack_decoder,
    } = h3;

    let peer_closed = std::pin::pin!(close.wait_peer_closed());
    let cmd = match select(close_cmd_rx, peer_closed).await {
        Either::Left((result, _)) => result.ok(),
        Either::Right(((), mut remaining_cmd)) => remaining_cmd.try_recv().ok().flatten(),
    };

    if let Some((code, reason)) = cmd {
        let capsule = Capsule::CloseWebTransportSession {
            code,
            reason: reason.clone(),
        };
        let mut capsule_bytes = Vec::new();
        capsule.encode(&mut capsule_bytes);

        let mut frame = Vec::with_capacity(16 + capsule_bytes.len());
        Frame::DATA.encode(&mut frame);
        if let Ok(len) = ProtoVarInt::try_from(capsule_bytes.len()) {
            len.encode(&mut frame);
            frame.extend_from_slice(&capsule_bytes);
            if write_all_bytes(&mut connect_send, Bytes::from(frame))
                .await
                .is_ok()
                && connect_send.finish().is_ok()
            {
                let grace = (conn.rtt() * 3).max(MIN_CLOSE_GRACE);
                let _ = compio::time::timeout(grace, close.wait_peer_closed()).await;
            }
        }

        if conn.close_reason().is_none() {
            conn.close(http3_varint(code), reason.as_bytes());
        }
        let done_err = close
            .reason()
            .unwrap_or(WtError::Connection(ConnectionError::LocallyClosed));
        close.mark_done(done_err);
    } else if let Some(err) = close.reason() {
        close.mark_done(err);
    }

    drop((control_send, control_recv, qpack_encoder, qpack_decoder));
}

async fn run_uni_demux(
    conn: Connection,
    session_id: ProtoVarInt,
    close: Arc<CloseReason>,
    uni_tx: async_channel::Sender<WtRecvStream>,
) {
    while let Ok(mut recv) = conn.accept_uni().await {
        let close = close.clone();
        let uni_tx = uni_tx.clone();
        compio::runtime::spawn(async move {
            let Ok(Ok(typ)) =
                compio::time::timeout(DEMUX_HEADER_TIMEOUT, read_varint(&mut recv)).await
            else {
                return;
            };
            match StreamUni(typ) {
                StreamUni::WEBTRANSPORT => {
                    let Ok(Ok(actual_session)) =
                        compio::time::timeout(DEMUX_HEADER_TIMEOUT, read_varint(&mut recv)).await
                    else {
                        return;
                    };
                    if actual_session == session_id {
                        let _ = uni_tx.send(WtRecvStream::new(recv, close)).await;
                    }
                }
                StreamUni::QPACK_ENCODER | StreamUni::QPACK_DECODER | StreamUni::CONTROL => {
                    close.wait_peer_closed().await;
                    drop(recv);
                }
                _ => {}
            }
        })
        .detach();
    }
}

async fn run_bi_demux(
    conn: Connection,
    session_id: ProtoVarInt,
    close: Arc<CloseReason>,
    bi_tx: async_channel::Sender<(WtSendStream, WtRecvStream)>,
) {
    while let Ok((send, mut recv)) = conn.accept_bi().await {
        let close = close.clone();
        let bi_tx = bi_tx.clone();
        compio::runtime::spawn(async move {
            let Ok(Ok(typ)) =
                compio::time::timeout(DEMUX_HEADER_TIMEOUT, read_varint(&mut recv)).await
            else {
                return;
            };
            if Frame(typ) != Frame::WEBTRANSPORT {
                return;
            }
            let Ok(Ok(actual_session)) =
                compio::time::timeout(DEMUX_HEADER_TIMEOUT, read_varint(&mut recv)).await
            else {
                return;
            };
            if actual_session == session_id {
                let _ = bi_tx
                    .send((
                        WtSendStream::new(send, close.clone()),
                        WtRecvStream::new(recv, close),
                    ))
                    .await;
            }
        })
        .detach();
    }
}

async fn write_all_bytes(
    send: &mut SendStream,
    data: Bytes,
) -> Result<(), compio_quic::WriteError> {
    if data.is_empty() {
        return Ok(());
    }
    let mut chunks = [data];
    send.write_all_chunks(&mut chunks).await
}

async fn read_varint(recv: &mut RecvStream) -> Result<ProtoVarInt, ExactReadError> {
    read_varint_optional(recv)
        .await?
        .ok_or(ExactReadError::UnexpectedEof)
}

async fn read_varint_optional(
    recv: &mut RecvStream,
) -> Result<Option<ProtoVarInt>, ExactReadError> {
    let mut buf = [0u8; 8];
    match recv.read_chunk(1, true).await? {
        Some(chunk) => {
            buf[0] = chunk.bytes[0];
        }
        None => return Ok(None),
    }
    let size = 1usize << (buf[0] >> 6);
    let mut filled = 1;
    while filled < size {
        match recv.read_chunk(size - filled, true).await? {
            Some(chunk) => {
                let n = chunk.bytes.len();
                buf[filled..filled + n].copy_from_slice(&chunk.bytes);
                filled += n;
            }
            None => return Err(ExactReadError::UnexpectedEof),
        }
    }
    let mut slice = &buf[..size];
    let value = ProtoVarInt::decode(&mut slice).map_err(|_| ExactReadError::UnexpectedEof)?;
    Ok(Some(value))
}

async fn read_vec_exact(recv: &mut RecvStream, len: usize) -> Result<Vec<u8>, ExactReadError> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        match recv.read_chunk(len - out.len(), true).await? {
            Some(chunk) => out.extend_from_slice(&chunk.bytes),
            None => return Err(ExactReadError::UnexpectedEof),
        }
    }
    Ok(out)
}

async fn read_exact_into(
    recv: &mut RecvStream,
    buf: &mut BytesMut,
    len: usize,
) -> Result<(), ExactReadError> {
    let mut remaining = len;
    while remaining > 0 {
        match recv.read_chunk(remaining, true).await? {
            Some(chunk) => {
                buf.extend_from_slice(&chunk.bytes);
                remaining -= chunk.bytes.len();
            }
            None => return Err(ExactReadError::UnexpectedEof),
        }
    }
    Ok(())
}

async fn skip_exact(recv: &mut RecvStream, mut remaining: u64) -> Result<(), ExactReadError> {
    while remaining > 0 {
        let take = remaining.min(8192) as usize;
        match recv.read_chunk(take, true).await? {
            Some(chunk) => remaining -= chunk.bytes.len() as u64,
            None => return Err(ExactReadError::UnexpectedEof),
        }
    }
    Ok(())
}

fn http3_varint(code: u32) -> compio_quic::VarInt {
    compio_quic::VarInt::try_from(error_to_http3(code))
        .expect("WebTransport HTTP/3 error code fits in QUIC VarInt")
}

fn map_handshake_write_error(error: compio_quic::WriteError) -> WtError {
    match error {
        compio_quic::WriteError::ConnectionLost(conn_err) => {
            WtError::from_connection_error(conn_err)
        }
        compio_quic::WriteError::ClosedStream => WtError::ClosedStream,
        compio_quic::WriteError::Stopped(code) => match error_from_http3(code.into_inner()) {
            Some(wt_code) => WtError::StreamStopped(wt_code),
            None => WtError::Protocol(format!("stream stopped: {code}")),
        },
        compio_quic::WriteError::ZeroRttRejected => WtError::Protocol("0-RTT rejected".to_owned()),
    }
}

fn map_settings_read_error(error: ExactReadError) -> WtError {
    match error {
        ExactReadError::UnexpectedEof => WtError::Settings("unexpected end of stream".to_owned()),
        ExactReadError::Read(compio_quic::ReadError::ConnectionLost(conn_err)) => {
            WtError::from_connection_error(conn_err)
        }
        ExactReadError::Read(other) => WtError::Settings(other.to_string()),
    }
}

fn map_connect_read_error(error: ExactReadError) -> WtError {
    match error {
        ExactReadError::UnexpectedEof => {
            WtError::HttpConnect("unexpected end of stream".to_owned())
        }
        ExactReadError::Read(compio_quic::ReadError::ConnectionLost(conn_err)) => {
            WtError::from_connection_error(conn_err)
        }
        ExactReadError::Read(other) => WtError::HttpConnect(other.to_string()),
    }
}

#[derive(Debug)]
struct PinnedCertVerifier {
    provider: Arc<CryptoProvider>,
    certificate_sha256: Vec<[u8; 32]>,
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let digest = ring::digest::digest(&ring::digest::SHA256, end_entity.as_ref());
        if self
            .certificate_sha256
            .iter()
            .any(|pin| pin.as_slice() == digest.as_ref())
        {
            return Ok(ServerCertVerified::assertion());
        }
        Err(rustls::Error::InvalidCertificate(
            rustls::CertificateError::UnknownIssuer,
        ))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn generate_certificate() -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), WtError> {
    let failed = |error: rcgen::Error| WtError::Tls(error.to_string());
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(failed)?;
    let mut params = rcgen::CertificateParams::new(vec!["localhost".to_owned()]).map_err(failed)?;
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::minutes(1);
    params.not_after = now + time::Duration::days(13);
    let certificate = params.self_signed(&key).map_err(failed)?;
    Ok((
        certificate.der().clone(),
        PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
    ))
}

fn sha256_hex(certificate: &CertificateDer<'_>) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, certificate.as_ref());
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
