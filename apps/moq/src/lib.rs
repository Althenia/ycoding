mod session;
mod websocket;
mod webtransport;
mod wire;

use bytes::Bytes;
use std::time::Duration;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

pub use websocket::{SUBPROTOCOL, accept_websocket, dial_websocket, offers_subprotocol};
pub use webtransport::{Listener, Request, dial_webtransport};

pub const ALPN: &str = "moqt-16";
pub const LOCAL_PATH: &str = "/moq/v5/local";
pub const AGENT_PATH: &str = "/moq/v5/agent";

const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Initiator,
    Responder,
}

impl Side {
    fn track(self) -> &'static str {
        match self {
            Self::Initiator => "initiator",
            Self::Responder => "responder",
        }
    }

    fn peer_track(self) -> &'static str {
        match self {
            Self::Initiator => "responder",
            Self::Responder => "initiator",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Incoming {
    Frame(Bytes),
    Oversized(u64),
    Failed,
    Closed { code: Option<u16>, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the peer refused the upgrade with HTTP {0}")]
    Status(u16),
    #[error("the peer did not select the {SUBPROTOCOL} subprotocol")]
    Subprotocol,
    #[error("TLS failed")]
    Tls,
    #[error("the connection could not be opened: {0:?}")]
    Io(std::io::ErrorKind),
    #[error("the peer closed the session with {0:?}")]
    Closed(Option<u16>),
    #[error("the peer violated the MoQ carrier contract")]
    Protocol,
    #[error("the MoQ handshake timed out")]
    Timeout,
    #[error("MoQ transport failed: {0}")]
    Transport(String),
}

pub struct Carrier {
    outgoing: Option<mpsc::UnboundedSender<Bytes>>,
    incoming: mpsc::Receiver<Incoming>,
    close: Option<oneshot::Sender<(u16, String, oneshot::Sender<()>)>>,
    task: Option<JoinHandle<()>>,
}

impl Carrier {
    pub fn send(&self, frame: Vec<u8>) -> bool {
        let Some(outgoing) = &self.outgoing else {
            return false;
        };
        // A terminated session reports its reason through `recv`, so sending stays accepted.
        let _ = outgoing.send(Bytes::from(frame));
        true
    }

    pub async fn recv(&mut self) -> Incoming {
        self.incoming.recv().await.unwrap_or(Incoming::Closed {
            code: None,
            reason: String::new(),
        })
    }

    pub async fn close(mut self, code: u16, reason: &str) {
        self.outgoing = None;
        let (done, transmitted) = oneshot::channel();
        if let Some(close) = self.close.take()
            && close.send((code, reason.into(), done)).is_ok()
        {
            let _ = timeout(CLOSE_TIMEOUT, transmitted).await;
        }
    }
}

impl Drop for Carrier {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
