use crate::{
    Carrier, Error, Options,
    compio_webtransport::{WtError, WtIncoming, WtListener, WtSession, dial_session},
    session::{self, Control},
};
use compio::runtime::JoinHandle;
use std::net::IpAddr;
use url::Url;

const PENDING: usize = 16;

pub struct Listener {
    requests: async_channel::Receiver<Request>,
    port: u16,
    certificates: Vec<String>,
    task: Option<JoinHandle<()>>,
}

pub struct Request {
    session: WtSession,
    control: Control<WtSession>,
    token: Option<Vec<u8>>,
}

impl Listener {
    pub fn bind(address: IpAddr) -> Result<Self, Error> {
        let mut wt = WtListener::bind(address).map_err(map_wt_error)?;
        let port = wt.port();
        let certificates = wt.certificate_sha256().to_vec();
        let (pending, requests) = async_channel::bounded(PENDING);
        let task = compio::runtime::spawn(async move {
            while let Some(incoming) = wt.accept().await {
                let pending = pending.clone();
                compio::runtime::spawn(async move {
                    if let Ok(request) = handshake(incoming).await {
                        let _ = pending.send(request).await;
                    }
                })
                .detach();
            }
        });
        Ok(Self {
            requests,
            port,
            certificates,
            task: Some(task),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn certificate_sha256(&self) -> &[String] {
        &self.certificates
    }

    pub async fn accept(&mut self) -> Option<Request> {
        self.requests.recv().await.ok()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.task.take();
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
        session::respond(self.session, self.control, options).await
    }

    pub fn reject(self, code: u16, reason: &str) {
        session::reject(&self.session, code, reason);
    }
}

async fn handshake(incoming: WtIncoming) -> Result<Request, Error> {
    let session = incoming.accept().await.map_err(map_wt_error)?;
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
    let session = dial_session(url, certificate_sha256)
        .await
        .map_err(map_wt_error)?;
    let control = session::client_setup(&session, token).await?;
    session::initiate(session, control, options).await
}

fn map_wt_error(error: WtError) -> Error {
    match error {
        WtError::Status(status) => Error::Status(status),
        WtError::Subprotocol => Error::Subprotocol,
        WtError::Io(kind) => Error::Io(kind),
        WtError::Closed(code, _) => Error::Closed(
            code.checked_sub(64)
                .and_then(|code| u16::try_from(code).ok()),
        ),
        other => Error::Transport(other.to_string()),
    }
}
