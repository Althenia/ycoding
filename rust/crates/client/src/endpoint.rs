use crate::Error;
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{
        self,
        client::IntoClientRequest,
        http::{StatusCode, header::AUTHORIZATION},
        protocol::WebSocketConfig,
    },
};
use url::{Host, Url};
use ycoding_protocol::limits;
use ycoding_schema::source_epoch::SourceEpoch;

const DOCUMENT_BYTES: usize = 65_536;
const DIAL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Endpoint {
    origin: Url,
    password: Option<String>,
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
            let current = tokio::task::spawn_blocking(move || read_registration(&path))
                .await
                .map_err(|_| Error::InvalidRegistration)??;
            if current != *registration {
                return Err(Error::IdentityMismatch);
            }
        }
        Ok(())
    }

    pub(crate) async fn open(
        &self,
    ) -> Result<
        (
            Health,
            WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
        ),
        Error,
    > {
        self.verify_registration().await?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .timeout(DIAL_TIMEOUT)
            .build()
            .map_err(|_| Error::Transport("health client"))?;
        let (request, socket_request) = self.requests(&client)?;
        let mut response = client
            .execute(request)
            .await
            .map_err(|_| Error::Transport("health request"))?;
        check_status(response.status(), StatusCode::OK)?;
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::Transport("health response"))?
        {
            if chunk.len() > DOCUMENT_BYTES - body.len() {
                return Err(Error::InvalidHealth);
            }
            body.extend_from_slice(&chunk);
        }
        let health = self.health(&body)?;
        self.verify_registration().await?;

        let config = WebSocketConfig::default()
            .max_message_size(Some(limits::SERVER_FRAME_BYTES as usize))
            .max_frame_size(Some(limits::SERVER_FRAME_BYTES as usize));
        let (socket, _) = tokio::time::timeout(
            DIAL_TIMEOUT,
            connect_async_with_config(socket_request, Some(config), true),
        )
        .await
        .map_err(|_| Error::Transport("WebSocket handshake timeout"))?
        .map_err(|error| match error {
            tungstenite::Error::Http(response) => {
                check_status(response.status(), StatusCode::SWITCHING_PROTOCOLS)
                    .err()
                    .unwrap_or(Error::Transport("WebSocket handshake"))
            }
            _ => Error::Transport("WebSocket handshake"),
        })?;
        Ok((health, socket))
    }

    fn requests(
        &self,
        client: &reqwest::Client,
    ) -> Result<(reqwest::Request, tungstenite::handshake::client::Request), Error> {
        let mut health_url = self.origin.clone();
        health_url.set_path("/api/health");
        let mut socket_url = self.origin.clone();
        let scheme = if self.origin.scheme() == "http" {
            "ws"
        } else {
            "wss"
        };
        socket_url
            .set_scheme(scheme)
            .map_err(|()| Error::InvalidEndpoint)?;
        socket_url.set_path("/ws/v5/local");
        let mut request = client.get(health_url);
        if let Some(password) = &self.password {
            request = request.basic_auth("ycoding", Some(password.as_str()));
        }
        let request = request.build().map_err(|_| Error::InvalidEndpoint)?;
        let mut socket_request = socket_url
            .as_str()
            .into_client_request()
            .map_err(|_| Error::InvalidEndpoint)?;
        if let Some(auth) = request.headers().get(AUTHORIZATION) {
            socket_request
                .headers_mut()
                .insert(AUTHORIZATION, auth.clone());
        }
        Ok((request, socket_request))
    }

    fn health(&self, body: &[u8]) -> Result<Health, Error> {
        let health: Health = serde_json::from_slice(body).map_err(|_| Error::InvalidHealth)?;
        if !health.healthy
            || health.version.is_empty()
            || health.pid == 0
            || SourceEpoch::new(health.source_epoch.as_str()).is_err()
        {
            return Err(Error::InvalidHealth);
        }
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

fn read_registration(path: &Path) -> Result<Registration, Error> {
    let io_error = |error: io::Error| Error::RegistrationIo(error.kind());
    if !path.metadata().map_err(io_error)?.is_file() {
        return Err(Error::InvalidRegistration);
    }
    let file = File::open(path).map_err(io_error)?;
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
    use super::{Endpoint, Error, Registration, StatusCode, check_status};
    use std::path::Path;
    use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;

    #[test]
    fn endpoint_auth_stays_on_the_selected_origin() {
        let endpoint =
            Endpoint::explicit("https://example.test:8443", Some("fixture".into())).unwrap();
        let (health, socket) = endpoint.requests(&reqwest::Client::new()).unwrap();
        assert_eq!(health.method(), reqwest::Method::GET);
        assert_eq!(
            health.url().as_str(),
            "https://example.test:8443/api/health"
        );
        assert_eq!(socket.uri(), "wss://example.test:8443/ws/v5/local");
        assert_eq!(
            health.headers()[AUTHORIZATION],
            "Basic eWNvZGluZzpmaXh0dXJl"
        );
        assert_eq!(
            socket.headers()[AUTHORIZATION],
            health.headers()[AUTHORIZATION]
        );
        assert!(socket.headers()[AUTHORIZATION].is_sensitive());

        let (health, socket) = Endpoint::explicit("http://127.0.0.1:8080", None)
            .unwrap()
            .requests(&reqwest::Client::new())
            .unwrap();
        assert!(!health.headers().contains_key(AUTHORIZATION));
        assert!(!socket.headers().contains_key(AUTHORIZATION));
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
                .health(
                    br#"{"healthy":true,"version":"test-v5","pid":42,"sourceEpoch":"source-a"}"#
                )
                .unwrap()
                .source_epoch,
            "source-a"
        );
        for body in [
            &br#"{"healthy":true,"version":"test-v5","pid":43,"sourceEpoch":"source-a"}"#[..],
            &br#"{"healthy":true,"version":"test-v5","pid":42,"sourceEpoch":"source-b"}"#[..],
            &br#"{"healthy":true,"version":"other-v5","pid":42,"sourceEpoch":"source-a"}"#[..],
        ] {
            assert!(matches!(
                endpoint.health(body),
                Err(Error::IdentityMismatch)
            ));
        }
        assert!(matches!(
            endpoint.health(
                br#"{"healthy":false,"version":"test-v5","pid":42,"sourceEpoch":"source-a"}"#
            ),
            Err(Error::InvalidHealth)
        ));
        assert!(matches!(
            Endpoint::from_registration(path, registration.clone(), "another"),
            Err(Error::IdentityMismatch)
        ));
        let client = reqwest::Client::new();
        for (raw, health_url, ws_url) in [
            (
                "http://0.0.0.0:5151",
                "http://127.0.0.1:5151/api/health",
                "ws://127.0.0.1:5151/ws/v5/local",
            ),
            (
                "http://[::]:5151",
                "http://[::1]:5151/api/health",
                "ws://[::1]:5151/ws/v5/local",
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
            let (health, ws) = managed.requests(&client).unwrap();
            assert_eq!(health.url().as_str(), health_url);
            assert_eq!(ws.uri(), ws_url);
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
}
