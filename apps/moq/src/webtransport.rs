use crate::{
    ALPN, Carrier, Error, LOCAL_PATH, Options,
    session::{self, Control},
};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use tokio::{sync::mpsc, task::JoinHandle};
use url::Url;
use web_transport_moq::{
    Client, ServerBuilder, Session,
    crypto::{Provider, default_provider, sha256},
    http::StatusCode,
    noq::{
        self,
        crypto::rustls::QuicClientConfig,
        rustls::{
            self, DigitallySignedStruct, SignatureScheme,
            client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
            crypto::{CryptoProvider, aws_lc_rs, verify_tls12_signature, verify_tls13_signature},
            pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
        },
    },
    proto::{ConnectRequest, ConnectResponse},
};

const PENDING: usize = 16;

pub struct Listener {
    requests: mpsc::Receiver<Request>,
    port: u16,
    certificates: Vec<String>,
    task: JoinHandle<()>,
}

pub struct Request {
    session: Session,
    control: Control<Session>,
    token: Option<Vec<u8>>,
}

impl Listener {
    pub fn bind(address: IpAddr) -> Result<Self, Error> {
        install_provider();
        let (certificate, key) = certificate()?;
        let digest = hex(sha256(&default_provider(), &certificate).as_ref());
        let mut server = ServerBuilder::new()
            .with_addr(SocketAddr::new(address, 0))
            .with_certificate(vec![certificate], key)
            .map_err(|error| Error::Transport(error.to_string()))?;
        let port = server
            .local_addr()
            .map_err(|error| Error::Io(error.kind()))?
            .port();
        let (pending, requests) = mpsc::channel(PENDING);
        let task = tokio::spawn(async move {
            while let Some(request) = server.accept().await {
                let pending = pending.clone();
                tokio::spawn(async move {
                    if let Ok(request) = handshake(request).await {
                        let _ = pending.send(request).await;
                    }
                });
            }
        });
        Ok(Self {
            requests,
            port,
            certificates: vec![digest],
            task,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn certificate_sha256(&self) -> &[String] {
        &self.certificates
    }

    pub async fn accept(&mut self) -> Option<Request> {
        self.requests.recv().await
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Request {
    pub fn token(&self) -> Option<&[u8]> {
        self.token.as_deref()
    }

    pub async fn accept(self, cap: u64) -> Result<Carrier, Error> {
        self.accept_with_options(Options::new(cap)).await
    }

    pub async fn accept_with_options(self, options: Options) -> Result<Carrier, Error> {
        session::respond(self.session, self.control, options, None).await
    }

    pub fn reject(self, code: u16, reason: &str) {
        session::reject(&self.session, code, reason);
    }
}

async fn handshake(request: web_transport_moq::Request) -> Result<Request, Error> {
    if request.url.path() != LOCAL_PATH {
        let _ = request.reject(StatusCode::NOT_FOUND).await;
        return Err(Error::Status(404));
    }
    if !request.protocols.iter().any(|protocol| protocol == ALPN) {
        let _ = request.reject(StatusCode::BAD_REQUEST).await;
        return Err(Error::Subprotocol);
    }
    let session = request
        .respond(ConnectResponse::OK.with_protocol(ALPN))
        .await
        .map_err(|error| Error::Transport(error.to_string()))?;
    let (control, token) = session::server_setup(&session).await?;
    Ok(Request {
        session,
        control,
        token,
    })
}

pub async fn dial_webtransport(
    url: Url,
    certificate_sha256: Vec<[u8; 32]>,
    token: Option<&[u8]>,
    cap: u64,
) -> Result<Carrier, Error> {
    dial_webtransport_with_options(url, certificate_sha256, token, Options::new(cap)).await
}

pub async fn dial_webtransport_with_options(
    url: Url,
    certificate_sha256: Vec<[u8; 32]>,
    token: Option<&[u8]>,
    options: Options,
) -> Result<Carrier, Error> {
    install_provider();
    let client = client(&url, certificate_sha256)?;
    let session = client
        .connect(ConnectRequest::new(url).with_protocol(ALPN))
        .await
        .map_err(|error| Error::Transport(error.to_string()))?;
    if session.protocol() != Some(ALPN) {
        return Err(Error::Subprotocol);
    }
    let control = session::client_setup(&session, token).await?;
    session::initiate(session, control, options, None).await
}

fn client(url: &Url, certificate_sha256: Vec<[u8; 32]>) -> Result<Client, Error> {
    let failed = |error: &dyn std::fmt::Display| Error::Transport(error.to_string());
    let provider = default_provider();
    let mut crypto = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| failed(&error))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned {
            provider,
            certificate_sha256,
        }))
        .with_no_client_auth();
    crypto.alpn_protocols = vec![web_transport_moq::ALPN.as_bytes().to_vec()];
    let crypto = QuicClientConfig::try_from(crypto).map_err(|error| failed(&error))?;
    let bind: SocketAddr = match url.host() {
        Some(url::Host::Ipv6(_)) => (std::net::Ipv6Addr::UNSPECIFIED, 0).into(),
        _ => (std::net::Ipv4Addr::UNSPECIFIED, 0).into(),
    };
    let endpoint = noq::Endpoint::client(bind).map_err(|error| Error::Io(error.kind()))?;
    Ok(Client::new(
        endpoint,
        noq::ClientConfig::new(Arc::new(crypto)),
    ))
}

#[derive(Debug)]
struct Pinned {
    provider: Provider,
    certificate_sha256: Vec<[u8; 32]>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let digest = sha256(&self.provider, certificate);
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
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            certificate,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            certificate,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn install_provider() {
    let _ = CryptoProvider::install_default(aws_lc_rs::default_provider());
}

fn certificate() -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), Error> {
    let failed = |error: rcgen::Error| Error::Transport(error.to_string());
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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
