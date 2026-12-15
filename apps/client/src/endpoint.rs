use crate::Error;
use futures_util::{StreamExt, pin_mut};
use http::{StatusCode, header::AUTHORIZATION};
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    time::Duration,
};
use url::{Host, Url};
use ycoding_moq::{Carrier, LOCAL_PATH, dial_webtransport};
use ycoding_protocol::limits;
use ycoding_schema::source_epoch::SourceEpoch;

const DOCUMENT_BYTES: usize = 65_536;
const DIAL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Endpoint {
    pub(super) origin: Url,
    pub(super) password: Option<String>,
    managed: Option<(PathBuf, Registration)>,
    private: Option<(u32, String)>,
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
struct Registration {
    id: String,
    version: String,
    pid: u32,
    url: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Health {
    healthy: bool,
    pub(crate) version: String,
    pub(crate) pid: u32,
    pub(crate) source_epoch: String,
    moq: Moq,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Moq {
    port: u16,
    certificate_sha256: Vec<String>,
}

impl Endpoint {
    pub fn explicit(url: &str, password: Option<String>) -> Result<Self, Error> {
        let origin = Url::parse(url).map_err(|_| Error::InvalidEndpoint)?;
        if !matches!(origin.scheme(), "http" | "https")
            || !origin.has_host()
            || origin.port() == Some(0)
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err(Error::InvalidEndpoint);
        }
        Ok(Self {
            origin,
            password: password.filter(|password| !password.is_empty()),
            managed: None,
            private: None,
        })
    }

    pub fn managed(registration: &Path, version: &str) -> Result<Self, Error> {
        Self::from_registration(registration, read_registration(registration)?, version)
    }

    pub fn registered(path: &Path) -> Result<Self, Error> {
        let registration = read_registration(path)?;
        let version = registration.version.clone();
        Self::from_registration(path, registration, &version)
    }

    #[cfg(unix)]
    pub fn registered_for_origin(path: &Path, file: File, url: &str) -> Result<Self, Error> {
        let requested = Self::explicit(url, None)?;
        requested.require_loopback()?;
        let registration = read_registration_file(file)?;
        let registered =
            Self::explicit(&registration.url, None).map_err(|_| Error::InvalidRegistration)?;
        if registered.origin != requested.origin {
            return Err(Error::IdentityMismatch);
        }
        let version = registration.version.clone();
        Self::from_registration(path, registration, &version)
    }

    pub fn private(url: &str, password: String, pid: u32, version: &str) -> Result<Self, Error> {
        if password.is_empty() || pid == 0 || version.is_empty() {
            return Err(Error::IdentityMismatch);
        }
        let mut endpoint = Self::explicit(url, Some(password))?;
        endpoint.require_loopback()?;
        endpoint.private = Some((pid, version.into()));
        Ok(endpoint)
    }

    fn from_registration(
        path: &Path,
        registration: Registration,
        version: &str,
    ) -> Result<Self, Error> {
        if registration.version != version
            || version.is_empty()
            || registration.pid == 0
            || registration.password.is_empty()
            || SourceEpoch::new(registration.id.as_str()).is_err()
        {
            return Err(Error::IdentityMismatch);
        }
        let mut endpoint = Self::explicit(&registration.url, Some(registration.password.clone()))?;
        let loopback = match endpoint.origin.host() {
            Some(Host::Ipv4(ip)) if ip.is_unspecified() => Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            Some(Host::Ipv6(ip)) if ip.is_unspecified() => Some(IpAddr::V6(Ipv6Addr::LOCALHOST)),
            _ => None,
        };
        if let Some(loopback) = loopback {
            endpoint
                .origin
                .set_ip_host(loopback)
                .map_err(|()| Error::InvalidEndpoint)?;
        }
        endpoint.require_loopback()?;
        endpoint.managed = Some((path.into(), registration));
        Ok(endpoint)
    }

    fn require_loopback(&self) -> Result<(), Error> {
        if self.origin.scheme() != "http"
            || !match self.origin.host() {
                Some(Host::Ipv4(ip)) => ip.is_loopback(),
                Some(Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            }
        {
            return Err(Error::InvalidEndpoint);
        }
        Ok(())
    }

    pub(crate) async fn verify_registration(&self) -> Result<(), Error> {
        if let Some((path, registration)) = &self.managed {
            let path = path.clone();
            let current = compio::runtime::spawn_blocking(move || read_registration(&path))
                .await
                .map_err(|_| Error::InvalidRegistration)??;
            if current != *registration {
                return Err(Error::IdentityMismatch);
            }
        }
        Ok(())
    }

    pub(crate) async fn open(&self) -> Result<(Health, Carrier), Error> {
        self.verify_registration().await?;
        let (response, token) = self.health_response().await?;
        check_status(response.status(), StatusCode::OK)?;
        let health = self.health(&document(response).await?)?;
        self.verify_registration().await?;

        let carrier = compio::time::timeout(
            DIAL_TIMEOUT,
            dial_webtransport(
                self.carrier_url(health.moq.port)?,
                pins(&health.moq.certificate_sha256)?,
                token.as_deref(),
                limits::SERVER_FRAME_BYTES,
            ),
        )
        .await
        .map_err(|_| Error::Transport("MoQ handshake timeout"))?
        .map_err(handshake_error)?;
        Ok((health, carrier))
    }

    async fn health_response(&self) -> Result<(cyper::Response, Option<Vec<u8>>), Error> {
        let client = http_client()?;
        let request = self.health_request(&client)?;
        let token = request
            .headers()
            .get(AUTHORIZATION)
            .map(|value| value.as_bytes().to_vec());
        let response = compio::time::timeout(DIAL_TIMEOUT, client.execute(request))
            .await
            .map_err(|_| Error::Transport("health request timed out"))?
            .map_err(|error| Error::Transport(health_failure(&error)))?;
        Ok((response, token))
    }

    /// Verify the exact managed owner, including while its native transport is starting or failed.
    pub async fn service_health(&self, instance: &str) -> Result<u16, Error> {
        self.check_instance(instance)?;
        self.verify_registration().await?;
        let (response, _) = self.health_response().await?;
        let status = response.status();
        if !matches!(status.as_u16(), 200 | 503 | 500) {
            check_status(status, StatusCode::OK)?;
        }
        self.health(&document(response).await?)?;
        self.verify_registration().await?;
        Ok(status.as_u16())
    }

    fn check_instance(&self, instance: &str) -> Result<(), Error> {
        if self
            .managed
            .as_ref()
            .is_some_and(|(_, owner)| owner.id == instance)
        {
            Ok(())
        } else {
            Err(Error::IdentityMismatch)
        }
    }

    /// Ask the registered owner to stop. The caller confirms release of the local service lease.
    pub async fn stop_service(&self, instance: &str) -> Result<(), Error> {
        self.check_instance(instance)?;
        self.verify_registration().await?;
        let mut url = self.origin.clone();
        url.set_path("/api/service/stop");
        let request = http_client()?
            .post(url)
            .map_err(|_| Error::InvalidEndpoint)?
            .basic_auth("ycoding", self.password.as_deref())
            .map_err(|_| Error::InvalidEndpoint)?
            .header("content-type", "application/json")
            .map_err(|_| Error::InvalidEndpoint)?
            .body(serde_json::json!({"instanceID": instance}).to_string());
        let response = compio::time::timeout(DIAL_TIMEOUT, request.send())
            .await
            .map_err(|_| Error::Transport("service stop was not confirmed"))?
            .map_err(|_| Error::Transport("service stop was not confirmed"))?;
        check_status(response.status(), StatusCode::OK)?;
        let body = serde_json::from_slice::<serde_json::Value>(&document(response).await?)
            .map_err(|_| Error::Transport("invalid service stop response"))?;
        if body["accepted"].as_bool() == Some(true) {
            Ok(())
        } else {
            Err(Error::Transport("the runtime refused the stop request"))
        }
    }

    fn health_request(&self, client: &cyper::Client) -> Result<cyper::Request, Error> {
        let mut health_url = self.origin.clone();
        health_url.set_path("/api/health");
        let mut request = client.get(health_url).map_err(|_| Error::InvalidEndpoint)?;
        if let Some(password) = &self.password {
            request = request
                .basic_auth("ycoding", Some(password.as_str()))
                .map_err(|_| Error::InvalidEndpoint)?;
        }
        Ok(request.build())
    }

    fn carrier_url(&self, port: u16) -> Result<Url, Error> {
        let mut url = self.origin.clone();
        url.set_scheme("https")
            .and_then(|()| url.set_port(Some(port)))
            .map_err(|()| Error::InvalidEndpoint)?;
        url.set_path(LOCAL_PATH);
        Ok(url)
    }

    fn health(&self, body: &[u8]) -> Result<Health, Error> {
        let health: Health = serde_json::from_slice(body).map_err(|_| Error::InvalidHealth)?;
        if !health.healthy
            || health.version.is_empty()
            || health.pid == 0
            || SourceEpoch::new(health.source_epoch.as_str()).is_err()
            || health.moq.port == 0
        {
            return Err(Error::InvalidHealth);
        }
        pins(&health.moq.certificate_sha256)?;
        if self.managed.as_ref().is_some_and(|(_, registered)| {
            registered.id != health.source_epoch
                || registered.pid != health.pid
                || registered.version != health.version
        }) || self
            .private
            .as_ref()
            .is_some_and(|(pid, version)| health.pid != *pid || health.version != *version)
        {
            return Err(Error::IdentityMismatch);
        }
        Ok(health)
    }
}

fn http_client() -> Result<cyper::Client, Error> {
    let _ = compio::rustls::crypto::ring::default_provider().install_default();
    cyper::Client::builder()
        .use_rustls_default()
        .redirect(cyper::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| Error::Transport("health client"))
}

async fn document(response: cyper::Response) -> Result<Vec<u8>, Error> {
    compio::time::timeout(DIAL_TIMEOUT, async {
        let mut body = Vec::new();
        let stream = response.bytes_stream();
        pin_mut!(stream);
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| Error::Transport("service response interrupted"))?;
            if chunk.len() > DOCUMENT_BYTES - body.len() {
                return Err(Error::InvalidHealth);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    })
    .await
    .map_err(|_| Error::Transport("service response timed out"))?
}

fn handshake_error(error: ycoding_moq::Error) -> Error {
    match error {
        ycoding_moq::Error::Closed(Some(4401 | 4403)) => Error::Authentication,
        ycoding_moq::Error::Closed(Some(1012)) => {
            Error::Transport("MoQ handshake refused: starting")
        }
        ycoding_moq::Error::Closed(_) => Error::Transport("MoQ handshake closed by the runtime"),
        ycoding_moq::Error::Io(io::ErrorKind::ConnectionRefused) => {
            Error::Transport("MoQ handshake connection refused")
        }
        ycoding_moq::Error::Io(_) => Error::Transport("MoQ handshake I/O failure"),
        ycoding_moq::Error::Timeout => Error::Transport("MoQ handshake timeout"),
        ycoding_moq::Error::Protocol => Error::Transport("MoQ handshake protocol violation"),
        ycoding_moq::Error::Status(_) => Error::Transport("MoQ handshake upgrade refused"),
        ycoding_moq::Error::Subprotocol => Error::Transport("MoQ handshake subprotocol mismatch"),
        ycoding_moq::Error::Tls => Error::Transport("MoQ handshake TLS failure"),
        ycoding_moq::Error::Transport(_) => Error::Transport("MoQ handshake transport failure"),
    }
}

fn health_failure(error: &cyper::Error) -> &'static str {
    let mut cause: &(dyn std::error::Error + 'static) = error;
    loop {
        if let Some(error) = cause.downcast_ref::<io::Error>() {
            return match error.kind() {
                io::ErrorKind::ConnectionRefused => "health connection refused",
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => {
                    "health connection reset"
                }
                io::ErrorKind::TimedOut => "health request timed out",
                _ => "health request I/O failure",
            };
        }
        let Some(source) = cause.source() else {
            break;
        };
        cause = source;
    }
    match error {
        cyper::Error::HyperClient(error) if error.is_connect() => "health connection failed",
        cyper::Error::HyperClient(_) => "health connection ended without a valid response",
        _ => "health request failed",
    }
}

fn read_registration(path: &Path) -> Result<Registration, Error> {
    let io_error = |error: io::Error| Error::RegistrationIo(error.kind());
    if !path.symlink_metadata().map_err(io_error)?.is_file() {
        return Err(Error::InvalidRegistration);
    }
    read_registration_file(File::open(path).map_err(io_error)?)
}

fn read_registration_file(file: File) -> Result<Registration, Error> {
    let io_error = |error: io::Error| Error::RegistrationIo(error.kind());
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err(Error::InvalidRegistration);
    }
    let mut contents = Vec::new();
    file.take(DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut contents)
        .map_err(io_error)?;
    if contents.len() > DOCUMENT_BYTES {
        return Err(Error::InvalidRegistration);
    }
    serde_json::from_slice(&contents).map_err(|_| Error::InvalidRegistration)
}

fn pins(digests: &[String]) -> Result<Vec<[u8; 32]>, Error> {
    if digests.is_empty() {
        return Err(Error::InvalidHealth);
    }
    digests
        .iter()
        .map(|digest| {
            let digest = digest.as_bytes();
            if digest.len() != 64
                || !digest
                    .iter()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
            {
                return Err(Error::InvalidHealth);
            }
            Ok(std::array::from_fn(|index| {
                let nibble = |byte: u8| match byte {
                    b'0'..=b'9' => byte - b'0',
                    _ => byte - b'a' + 10,
                };
                nibble(digest[index * 2]) << 4 | nibble(digest[index * 2 + 1])
            }))
        })
        .collect()
}

fn check_status(status: StatusCode, expected: StatusCode) -> Result<(), Error> {
    match status {
        _ if status == expected => Ok(()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Error::Authentication),
        _ if status.is_redirection() => Err(Error::Redirect),
        _ => Err(Error::EndpointStatus(status.as_u16())),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AUTHORIZATION, Endpoint, Error, Registration, StatusCode, check_status, http_client,
    };
    use std::path::Path;

    const MOQ: &str = r#""moq":{"port":4433,"certificateSha256":["00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"]}"#;

    fn body(fields: &str) -> Vec<u8> {
        format!("{{{fields},{MOQ}}}").into_bytes()
    }

    #[test]
    fn endpoint_auth_stays_on_the_selected_origin() {
        let endpoint =
            Endpoint::explicit("https://example.test:8443", Some("fixture".into())).unwrap();
        let health = endpoint.health_request(&http_client().unwrap()).unwrap();
        assert_eq!(health.method(), &http::Method::GET);
        assert_eq!(
            health.url().as_str(),
            "https://example.test:8443/api/health"
        );
        assert_eq!(
            health.headers()[AUTHORIZATION],
            "Basic eWNvZGluZzpmaXh0dXJl"
        );
        assert_eq!(
            endpoint.carrier_url(4433).unwrap().as_str(),
            "https://example.test:4433/moq/v5/local"
        );

        let health = Endpoint::explicit("http://127.0.0.1:8080", None)
            .unwrap()
            .health_request(&http_client().unwrap())
            .unwrap();
        assert!(!health.headers().contains_key(AUTHORIZATION));
        assert!(matches!(
            check_status(StatusCode::TEMPORARY_REDIRECT, StatusCode::OK),
            Err(Error::Redirect)
        ));
        assert!(matches!(
            check_status(StatusCode::UNAUTHORIZED, StatusCode::OK),
            Err(Error::Authentication)
        ));
        for url in [
            "http://user@127.0.0.1",
            "http://127.0.0.1/api",
            "http://127.0.0.1/?x=1",
            "http://127.0.0.1/#fragment",
            "http://127.0.0.1:0",
            "ws://127.0.0.1",
        ] {
            assert!(
                matches!(Endpoint::explicit(url, None), Err(Error::InvalidEndpoint)),
                "{url}"
            );
        }
    }

    #[compio::test]
    async fn health_failures_keep_their_transport_cause() {
        let refused = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let refused_url = format!("http://{}", refused.local_addr().unwrap());
        drop(refused);
        let result = Endpoint::explicit(&refused_url, None)
            .unwrap()
            .health_response()
            .await;
        assert!(
            matches!(result, Err(Error::Transport("health connection refused"))),
            "{:?}",
            result.err()
        );

        let closing = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closing_url = format!("http://{}", closing.local_addr().unwrap());
        let closer = std::thread::spawn(move || drop(closing.accept().unwrap()));
        let result = Endpoint::explicit(&closing_url, None)
            .unwrap()
            .health_response()
            .await;
        closer.join().unwrap();
        assert!(
            matches!(
                result,
                Err(Error::Transport(
                    "health connection ended without a valid response" | "health connection reset"
                ))
            ),
            "{:?}",
            result.err()
        );

        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let silent_url = format!("http://{}", silent.local_addr().unwrap());
        let result = Endpoint::explicit(&silent_url, None)
            .unwrap()
            .health_response()
            .await;
        drop(silent);
        assert!(
            matches!(result, Err(Error::Transport("health request timed out"))),
            "{:?}",
            result.err()
        );
    }

    #[test]
    fn health_requires_a_well_formed_moq_endpoint() {
        let endpoint = Endpoint::explicit("http://127.0.0.1:5151", None).unwrap();
        let identity = r#""healthy":true,"version":"test-v5","pid":42,"sourceEpoch":"source-a""#;
        assert_eq!(endpoint.health(&body(identity)).unwrap().moq.port, 4433);
        for moq in [
            "",
            r#","moq":null"#,
            r#","moq":{"port":4433}"#,
            r#","moq":{"port":0,"certificateSha256":["00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"]}"#,
            r#","moq":{"port":4433,"certificateSha256":[]}"#,
            r#","moq":{"port":4433,"certificateSha256":["00112233445566778899AABBCCDDEEFF00112233445566778899aabbccddeeff"]}"#,
            r#","moq":{"port":4433,"certificateSha256":["0011"]}"#,
            r#","moq":{"port":70000,"certificateSha256":["00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"]}"#,
        ] {
            assert!(
                matches!(
                    endpoint.health(format!("{{{identity}{moq}}}").as_bytes()),
                    Err(Error::InvalidHealth)
                ),
                "{moq}"
            );
        }
    }

    #[test]
    fn managed_health_fences_registration_identity() {
        let registration = Registration {
            id: "source-a".into(),
            version: "test-v5".into(),
            pid: 42,
            url: "http://127.0.0.1:5151".into(),
            password: "fixture".into(),
        };
        let path = Path::new("synthetic-service.json");
        let endpoint = Endpoint::from_registration(path, registration.clone(), "test-v5").unwrap();
        assert_eq!(
            endpoint
                .health(&body(
                    r#""healthy":true,"version":"test-v5","pid":42,"sourceEpoch":"source-a""#
                ))
                .unwrap()
                .source_epoch,
            "source-a"
        );
        for fields in [
            r#""healthy":true,"version":"test-v5","pid":43,"sourceEpoch":"source-a""#,
            r#""healthy":true,"version":"test-v5","pid":42,"sourceEpoch":"source-b""#,
            r#""healthy":true,"version":"other-v5","pid":42,"sourceEpoch":"source-a""#,
        ] {
            assert!(matches!(
                endpoint.health(&body(fields)),
                Err(Error::IdentityMismatch)
            ));
        }
        assert!(matches!(
            endpoint.health(&body(
                r#""healthy":false,"version":"test-v5","pid":42,"sourceEpoch":"source-a""#
            )),
            Err(Error::InvalidHealth)
        ));
        assert!(matches!(
            Endpoint::from_registration(path, registration.clone(), "another"),
            Err(Error::IdentityMismatch)
        ));
        let client = http_client().unwrap();
        for (raw, health_url, carrier_url) in [
            (
                "http://0.0.0.0:5151",
                "http://127.0.0.1:5151/api/health",
                "https://127.0.0.1:4433/moq/v5/local",
            ),
            (
                "http://[::]:5151",
                "http://[::1]:5151/api/health",
                "https://[::1]:4433/moq/v5/local",
            ),
        ] {
            let managed = Endpoint::from_registration(
                path,
                Registration {
                    url: raw.into(),
                    ..registration.clone()
                },
                "test-v5",
            )
            .unwrap();
            let health = managed.health_request(&client).unwrap();
            assert_eq!(health.url().as_str(), health_url);
            assert_eq!(managed.carrier_url(4433).unwrap().as_str(), carrier_url);
            assert_eq!(managed.managed.as_ref().unwrap().1.url, raw);
            assert!(matches!(
                Endpoint::private(raw, "fixture".into(), 42, "test-v5"),
                Err(Error::InvalidEndpoint)
            ));
        }
        let foreign = Registration {
            url: "http://example.test:5151".into(),
            ..registration
        };
        assert!(matches!(
            Endpoint::from_registration(path, foreign, "test-v5"),
            Err(Error::InvalidEndpoint)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn registered_for_origin_matches_only_exact_loopback_origin_and_fences_identity() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let write_reg = |name: &str, url: &str| {
            let path = dir.path().join(name);
            let body = serde_json::json!({
                "id": "source-loopback",
                "version": "0.3.0",
                "pid": 4242,
                "url": url,
                "password": "loopback-secret",
            });
            std::fs::write(&path, body.to_string()).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            path
        };

        let ipv4_path = write_reg("service.json", "http://127.0.0.1:42889");
        for requested in ["http://127.0.0.1:42889", "http://127.0.0.1:42889/"] {
            let file = std::fs::File::open(&ipv4_path).unwrap();
            let endpoint = Endpoint::registered_for_origin(&ipv4_path, file, requested).unwrap();
            let request = endpoint.health_request(&http_client().unwrap()).unwrap();
            assert_eq!(request.url().as_str(), "http://127.0.0.1:42889/api/health");
            assert_eq!(
                request.headers()[AUTHORIZATION],
                "Basic eWNvZGluZzpsb29wYmFjay1zZWNyZXQ="
            );
            assert!(
                endpoint
                    .health(&body(
                        r#""healthy":true,"version":"0.3.0","pid":4242,"sourceEpoch":"source-loopback""#
                    ))
                    .is_ok()
            );
            assert!(matches!(
                endpoint.health(&body(
                    r#""healthy":true,"version":"0.3.0","pid":9999,"sourceEpoch":"source-loopback""#
                )),
                Err(Error::IdentityMismatch)
            ));
            assert!(matches!(
                endpoint.health(&body(
                    r#""healthy":true,"version":"0.3.0","pid":4242,"sourceEpoch":"other-epoch""#
                )),
                Err(Error::IdentityMismatch)
            ));
        }

        let ipv6_path = write_reg("service-ipv6.json", "http://[::1]:43123");
        for requested in ["http://[::1]:43123", "http://[0:0:0:0:0:0:0:1]:43123/"] {
            let file = std::fs::File::open(&ipv6_path).unwrap();
            let endpoint = Endpoint::registered_for_origin(&ipv6_path, file, requested).unwrap();
            assert_eq!(
                endpoint
                    .health_request(&http_client().unwrap())
                    .unwrap()
                    .url()
                    .as_str(),
                "http://[::1]:43123/api/health"
            );
        }

        let wrong_port_file = std::fs::File::open(&ipv4_path).unwrap();
        assert!(matches!(
            Endpoint::registered_for_origin(&ipv4_path, wrong_port_file, "http://127.0.0.1:42890"),
            Err(Error::IdentityMismatch)
        ));

        for (name, wildcard_url, requested) in [
            (
                "service-wild4.json",
                "http://0.0.0.0:42889",
                "http://127.0.0.1:42889",
            ),
            (
                "service-wild6.json",
                "http://[::]:42889",
                "http://[::1]:42889",
            ),
        ] {
            let path = write_reg(name, wildcard_url);
            let file = std::fs::File::open(&path).unwrap();
            assert!(matches!(
                Endpoint::registered_for_origin(&path, file, requested),
                Err(Error::IdentityMismatch)
            ));
        }

        for rejected in [
            "https://127.0.0.1:42889",
            "http://localhost:42889",
            "http://example.test:42889",
            "http://192.0.2.1:42889",
        ] {
            let file = std::fs::File::open(&ipv4_path).unwrap();
            assert!(
                matches!(
                    Endpoint::registered_for_origin(&ipv4_path, file, rejected),
                    Err(Error::InvalidEndpoint)
                ),
                "{rejected}"
            );
        }

        let symlink = dir.path().join("service-link.json");
        std::os::unix::fs::symlink(&ipv4_path, &symlink).unwrap();
        assert!(matches!(
            super::read_registration(&symlink),
            Err(Error::InvalidRegistration)
        ));
    }
}
