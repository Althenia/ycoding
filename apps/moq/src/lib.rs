pub mod compio_qmux;
pub mod compio_webtransport;
mod session;
pub mod transport;
mod websocket;
mod webtransport;
mod wire;

use bytes::Bytes;
use compio::{runtime::JoinHandle, time::timeout};
use futures_channel::oneshot;
use futures_util::{FutureExt, future::Fuse, pin_mut, select_biased};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

pub use compio_ws::tungstenite;

pub use websocket::{
    SUBPROTOCOL, accept_websocket, accept_websocket_with_options, dial_websocket,
    dial_websocket_with_options, offers_subprotocol,
};
pub use webtransport::{Listener, Request, dial_webtransport, dial_webtransport_with_options};

pub const ALPN: &str = "moqt-16";
pub const LOCAL_PATH: &str = "/moq/v5/local";
pub const AGENT_PATH: &str = "/moq/v5/agent";
pub const CONTROL_TRACK: &str = "control";
pub const RESET_DELIVERY_TIMEOUT: u32 = 0x2;
pub const MAX_PRIORITY: u8 = 3;
pub const REQUEST_ERROR_INTERNAL_ERROR: u64 = 0x0;
pub const REQUEST_ERROR_UNAUTHORIZED: u64 = 0x1;
pub const REQUEST_ERROR_NOT_SUPPORTED: u64 = 0x3;
pub const REQUEST_ERROR_DOES_NOT_EXIST: u64 = 0x10;

const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const SUBGROUP_QUEUE_CAP: usize = 64;
const STATUS_QUEUE_CAP: usize = 64;
const TRACK_CMDS_CAP: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mapping {
    Legacy,
    Tracks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub cap: u64,
    pub allow_tracks: bool,
}

impl Options {
    pub const fn new(cap: u64) -> Self {
        Self {
            cap,
            allow_tracks: true,
        }
    }

    pub const fn legacy(cap: u64) -> Self {
        Self {
            cap,
            allow_tracks: false,
        }
    }
}

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishDoneCode {
    InternalError = 0x0,
    Unauthorized = 0x1,
    TrackEnded = 0x2,
    GoingAway = 0x4,
    TooFarBehind = 0x6,
}

impl PublishDoneCode {
    pub const fn as_u64(self) -> u64 {
        self as u64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishDoneStatus {
    Known(PublishDoneCode),
    Unknown(u64),
}

impl PublishDoneStatus {
    pub const fn from_code(code: u64) -> Self {
        match code {
            0x0 => Self::Known(PublishDoneCode::InternalError),
            0x1 => Self::Known(PublishDoneCode::Unauthorized),
            0x2 => Self::Known(PublishDoneCode::TrackEnded),
            0x4 => Self::Known(PublishDoneCode::GoingAway),
            0x6 => Self::Known(PublishDoneCode::TooFarBehind),
            other => Self::Unknown(other),
        }
    }

    pub const fn code(self) -> u64 {
        match self {
            Self::Known(code) => code.as_u64(),
            Self::Unknown(code) => code,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Initiator,
    Responder,
}

impl Side {
    fn legacy_track(self) -> &'static str {
        match self {
            Self::Initiator => "initiator",
            Self::Responder => "responder",
        }
    }

    fn legacy_peer_track(self) -> &'static str {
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

#[derive(Debug, PartialEq, Eq)]
pub enum TrackEvent {
    Frame {
        subgroup: u64,
        payload: Bytes,
    },
    SubgroupEnded {
        subgroup: u64,
    },
    SubgroupReset {
        subgroup: u64,
        code: u32,
    },
    Oversized {
        subgroup: u64,
        length: u64,
    },
    Done {
        code: PublishDoneStatus,
        reason: String,
    },
    Rejected {
        code: u64,
        reason: String,
    },
    Failed,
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

const DROPPED_CLOSE_CODE: u16 = 1011;

pub struct Carrier {
    mapping: Mapping,
    outgoing: Option<async_channel::Sender<Bytes>>,
    incoming: async_channel::Receiver<Incoming>,
    resumed: async_channel::Receiver<()>,
    commands: Option<async_channel::Sender<session::QueuedSubscribe>>,
    track_requests: Option<async_channel::Receiver<TrackRequest>>,
    reap: async_channel::Sender<()>,
    close: Option<oneshot::Sender<(u16, String, oneshot::Sender<()>)>>,
    task: Option<JoinHandle<()>>,
    pace: Option<std::sync::Arc<compio_qmux::LinkPace>>,
}

impl Carrier {
    pub fn mapping(&self) -> Mapping {
        self.mapping
    }

    /// At most one partly filled WebSocket message per interval; zero writes at once.
    pub fn set_record_interval(&self, interval: std::time::Duration) {
        if let Some(pace) = &self.pace {
            pace.set_record_interval(interval);
        }
    }

    pub fn set_keepalive(&self, interval: std::time::Duration, timeout: std::time::Duration) {
        if let Some(pace) = &self.pace {
            pace.set_keepalive(interval, timeout);
        }
    }

    pub fn send(&self, frame: impl Into<Bytes>) -> bool {
        let Some(outgoing) = &self.outgoing else {
            return false;
        };
        outgoing.try_send(frame.into()).is_ok()
    }

    pub fn send_capacity(&self) -> usize {
        self.outgoing
            .as_ref()
            .filter(|sender| !sender.is_closed())
            .map_or(0, |sender| {
                sender
                    .capacity()
                    .unwrap_or(usize::MAX)
                    .saturating_sub(sender.len())
            })
    }

    pub fn send_resumed(&self) -> impl Future<Output = ()> + use<> {
        let resumed = self.resumed.clone();
        async move {
            if resumed.recv().await.is_err() {
                std::future::pending().await
            }
        }
    }

    pub async fn recv(&mut self) -> Incoming {
        self.incoming.recv().await.unwrap_or(Incoming::Closed {
            code: None,
            reason: String::new(),
        })
    }

    pub fn try_recv(&mut self) -> Option<Incoming> {
        match self.incoming.try_recv() {
            Ok(incoming) => Some(incoming),
            Err(async_channel::TryRecvError::Empty) => None,
            Err(async_channel::TryRecvError::Closed) => Some(Incoming::Closed {
                code: None,
                reason: String::new(),
            }),
        }
    }

    pub fn subscribe_track(&self, track: impl Into<String>) -> Result<TrackReceiver, Error> {
        self.subscribe(track.into(), false)
    }

    pub fn subscribe_receipted_track(
        &self,
        track: impl Into<String>,
    ) -> Result<TrackReceiver, Error> {
        self.subscribe(track.into(), true)
    }

    fn subscribe(&self, track: String, receipts: bool) -> Result<TrackReceiver, Error> {
        if self.mapping != Mapping::Tracks {
            return Err(Error::Protocol);
        }
        if track.is_empty() || track == CONTROL_TRACK {
            return Err(Error::Protocol);
        }
        let Some(commands) = &self.commands else {
            return Err(Error::Closed(None));
        };
        let (durable_tx, durable_rx) = async_channel::bounded(64);
        let (delta_tx, delta_rx) = async_channel::bounded(64);
        let (status_tx, status_rx) = async_channel::bounded(STATUS_QUEUE_CAP);
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let request_id = receipts.then(|| Arc::new(std::sync::OnceLock::new()));
        commands
            .try_send(session::QueuedSubscribe {
                track,
                request_id: request_id.clone(),
                durable: durable_tx,
                delta: delta_tx,
                status: status_tx,
                accepted: accepted_tx,
            })
            .map_err(|error| match error {
                async_channel::TrySendError::Full(_) => {
                    Error::Transport("track command queue is full".into())
                }
                async_channel::TrySendError::Closed(_) => Error::Closed(None),
            })?;
        Ok(TrackReceiver {
            request_id,
            durable: durable_rx,
            delta: delta_rx,
            status: status_rx,
            accepted: Some(accepted_rx),
            terminal: None,
            finished: false,
            durable_closed: false,
            delta_closed: false,
            status_closed: false,
            reap: Some(self.reap.clone()),
        })
    }

    pub fn take_track_requests(&mut self) -> Option<async_channel::Receiver<TrackRequest>> {
        self.track_requests.take()
    }

    pub async fn accept_track(&mut self) -> Option<TrackRequest> {
        self.track_requests.as_ref()?.recv().await.ok()
    }

    pub async fn close(mut self, code: u16, reason: &str) {
        self.outgoing = None;
        self.commands = None;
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
        if let Some(close) = self.close.take() {
            let (done, _) = oneshot::channel();
            if close
                .send((DROPPED_CLOSE_CODE, "local_fault".into(), done))
                .is_ok()
                && let Some(task) = self.task.take()
            {
                task.detach();
            }
        }
    }
}

pub struct TrackRequest {
    receipt_id: Option<u64>,
    track: String,
    decision: Option<oneshot::Sender<session::TrackDecision>>,
}

impl TrackRequest {
    pub fn receipt_id(&self) -> Option<u64> {
        self.receipt_id
    }

    pub fn track(&self) -> &str {
        &self.track
    }

    pub fn accept(self, priority: u8) -> TrackPublisher {
        self.accept_bounded(priority, TRACK_CMDS_CAP)
    }

    pub fn accept_bounded(mut self, priority: u8, capacity: usize) -> TrackPublisher {
        let (cmds_tx, cmds_rx) = async_channel::bounded(capacity.clamp(1, TRACK_CMDS_CAP));
        let (abort_tx, abort_rx) = oneshot::channel();
        let (closed_tx, closed_rx) = see::sync::channel(false);
        let sent = self.decision.take().is_some_and(|decision| {
            decision
                .send(session::TrackDecision::Accept {
                    priority: priority.min(MAX_PRIORITY),
                    cmds: cmds_rx,
                    abort_end: abort_rx,
                    closed: closed_tx,
                })
                .is_ok()
        });
        if !sent {
            let (closed_tx, closed_rx) = see::sync::channel(true);
            drop(closed_tx);
            return TrackPublisher {
                cmds: None,
                abort_end: None,
                next_subgroup: Arc::new(AtomicU64::new(1)),
                closed: closed_rx,
            };
        }
        TrackPublisher {
            cmds: Some(cmds_tx),
            abort_end: Some(abort_tx),
            next_subgroup: Arc::new(AtomicU64::new(1)),
            closed: closed_rx,
        }
    }

    pub fn reject(mut self, code: u64, reason: &str) {
        if let Some(decision) = self.decision.take() {
            let _ = decision.send(session::TrackDecision::Reject {
                code,
                reason: reason.into(),
            });
        }
    }
}

impl Drop for TrackRequest {
    fn drop(&mut self) {
        if let Some(decision) = self.decision.take() {
            let _ = decision.send(session::TrackDecision::Reject {
                code: REQUEST_ERROR_DOES_NOT_EXIST,
                reason: "does not exist".into(),
            });
        }
    }
}

pub struct TrackPublisher {
    cmds: Option<async_channel::Sender<session::PublishCmd>>,
    abort_end: Option<oneshot::Sender<(PublishDoneCode, String)>>,
    next_subgroup: Arc<AtomicU64>,
    closed: see::sync::Receiver<bool>,
}

impl TrackPublisher {
    pub fn send(&self, frame: impl Into<Bytes>) -> bool {
        if self.is_closed() {
            return false;
        }
        self.cmds.as_ref().is_some_and(|cmds| {
            cmds.try_send(session::PublishCmd::Frame(frame.into()))
                .is_ok()
        })
    }

    pub async fn send_wait(&self, frame: impl Into<Bytes>) -> bool {
        self.queue_wait(session::PublishCmd::Frame(frame.into()))
            .await
    }

    async fn queue_wait(&self, command: session::PublishCmd) -> bool {
        if self.is_closed() {
            return false;
        }
        let Some(cmds) = &self.cmds else {
            return false;
        };
        let command = match cmds.try_send(command) {
            Ok(()) => return true,
            Err(async_channel::TrySendError::Closed(_)) => return false,
            Err(async_channel::TrySendError::Full(command)) => command,
        };
        let send = cmds.send(command).fuse();
        let deadline =
            compio::runtime::spawn(compio::time::sleep(session::DELIVERY_TIMEOUT)).fuse();
        pin_mut!(send, deadline);
        select_biased! {
            result = send => result.is_ok(),
            _ = deadline => false,
        }
    }

    pub fn open_subgroup(&self, priority: u8) -> Result<SubgroupPublisher, Error> {
        self.open_subgroup_bounded(priority, SUBGROUP_QUEUE_CAP)
    }

    pub fn open_subgroup_bounded(
        &self,
        priority: u8,
        capacity: usize,
    ) -> Result<SubgroupPublisher, Error> {
        if self.is_closed() {
            return Err(Error::Closed(None));
        }
        let Some(cmds) = &self.cmds else {
            return Err(Error::Closed(None));
        };
        let id = self.next_subgroup.fetch_add(1, Ordering::Relaxed);
        let (sub_tx, sub_rx) = async_channel::bounded(capacity.clamp(1, SUBGROUP_QUEUE_CAP));
        let (reset_tx, reset_rx) = oneshot::channel();
        cmds.try_send(session::PublishCmd::OpenSubgroup {
            id,
            priority: priority.min(MAX_PRIORITY),
            cmds: sub_rx,
            reset: reset_rx,
        })
        .map_err(|_| Error::Closed(None))?;
        Ok(SubgroupPublisher {
            id,
            cmds: Some(sub_tx),
            reset: Some(reset_tx),
            closed: self.closed.clone(),
        })
    }

    pub fn end(mut self, code: PublishDoneCode, reason: &str) {
        if code == PublishDoneCode::TrackEnded {
            if let Some(cmds) = self.cmds.take() {
                let _ = cmds.try_send(session::PublishCmd::End {
                    code,
                    reason: reason.into(),
                });
            }
            self.abort_end = None;
        } else {
            if let Some(abort) = self.abort_end.take() {
                let _ = abort.send((code, reason.into()));
            }
            self.cmds = None;
        }
    }

    pub async fn end_after_queued(mut self, code: PublishDoneCode, reason: &str) {
        if self
            .queue_wait(session::PublishCmd::End {
                code,
                reason: reason.into(),
            })
            .await
        {
            self.cmds = None;
            self.abort_end = None;
        } else {
            self.end(code, reason);
        }
    }

    pub fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    pub async fn closed(&self) {
        let mut rx = self.closed.clone();
        let _ = rx.wait_for(|closed| *closed).await;
    }
}

impl Drop for TrackPublisher {
    fn drop(&mut self) {
        self.abort_end = None;
        if let Some(cmds) = self.cmds.take() {
            let _ = cmds.try_send(session::PublishCmd::End {
                code: PublishDoneCode::TrackEnded,
                reason: String::new(),
            });
        }
    }
}

pub struct SubgroupPublisher {
    id: u64,
    cmds: Option<async_channel::Sender<Bytes>>,
    reset: Option<oneshot::Sender<u32>>,
    closed: see::sync::Receiver<bool>,
}

impl SubgroupPublisher {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn send(&self, frame: impl Into<Bytes>) -> bool {
        if *self.closed.borrow() {
            return false;
        }
        self.cmds
            .as_ref()
            .is_some_and(|cmds| cmds.try_send(frame.into()).is_ok())
    }

    pub fn finish(mut self) {
        self.reset = None;
        self.cmds = None;
    }

    pub fn reset(mut self, code: u32) {
        if let Some(reset) = self.reset.take() {
            let _ = reset.send(code);
        }
        self.cmds = None;
    }

    pub fn reset_timeout(self) {
        self.reset(RESET_DELIVERY_TIMEOUT);
    }
}

impl Drop for SubgroupPublisher {
    fn drop(&mut self) {
        self.reset = None;
        self.cmds = None;
    }
}

pub struct TrackReceiver {
    request_id: Option<Arc<std::sync::OnceLock<u64>>>,
    durable: async_channel::Receiver<TrackEvent>,
    delta: async_channel::Receiver<TrackEvent>,
    status: async_channel::Receiver<TrackEvent>,
    accepted: Option<oneshot::Receiver<()>>,
    terminal: Option<TrackEvent>,
    finished: bool,
    durable_closed: bool,
    delta_closed: bool,
    status_closed: bool,
    reap: Option<async_channel::Sender<()>>,
}

impl TrackReceiver {
    pub fn queued_events(&self) -> (usize, usize) {
        (self.durable.len(), self.delta.len())
    }

    pub fn receipt_id(&self) -> Option<u64> {
        self.request_id.as_ref()?.get().copied()
    }

    /// Resolves once the publisher answered SUBSCRIBE_OK; fails if the subscription ended first.
    pub fn take_accepted(&mut self) -> Option<oneshot::Receiver<()>> {
        self.accepted.take()
    }

    pub async fn recv(&mut self) -> Option<TrackEvent> {
        if self.finished {
            return None;
        }
        if let Some(terminal) = self.terminal.take() {
            if let Ok(event) = self.durable.try_recv() {
                self.terminal = Some(terminal);
                return Some(event);
            }
            if matches!(
                terminal,
                TrackEvent::Done {
                    code: PublishDoneStatus::Known(PublishDoneCode::TrackEnded),
                    ..
                }
            ) && let Ok(event) = self.delta.try_recv()
            {
                self.terminal = Some(terminal);
                return Some(event);
            }
            self.finished = true;
            self.reap = None;
            return Some(terminal);
        }
        loop {
            if self.durable_closed && self.delta_closed && self.status_closed {
                self.finished = true;
                self.reap = None;
                return None;
            }
            let durable = if self.durable_closed {
                Fuse::terminated()
            } else {
                self.durable.recv().fuse()
            };
            let status = if self.status_closed {
                Fuse::terminated()
            } else {
                self.status.recv().fuse()
            };
            let delta = if self.delta_closed {
                Fuse::terminated()
            } else {
                self.delta.recv().fuse()
            };
            pin_mut!(durable, status, delta);
            select_biased! {
                event = durable => match event {
                    Ok(event) => return Some(event),
                    Err(_) => self.durable_closed = true,
                },
                event = status => match event {
                    Ok(event) => {
                        if let Ok(durable) = self.durable.try_recv() {
                            self.terminal = Some(event);
                            return Some(durable);
                        }
                        if matches!(
                            event,
                            TrackEvent::Done {
                                code: PublishDoneStatus::Known(PublishDoneCode::TrackEnded),
                                ..
                            }
                        ) && let Ok(delta) = self.delta.try_recv()
                        {
                            self.terminal = Some(event);
                            return Some(delta);
                        }
                        self.finished = true;
                        self.reap = None;
                        return Some(event);
                    }
                    Err(_) => self.status_closed = true,
                },
                event = delta => match event {
                    Ok(event) => return Some(event),
                    Err(_) => self.delta_closed = true,
                },
                complete => {
                    self.finished = true;
                    self.reap = None;
                    return None;
                }
            }
        }
    }

    pub fn unsubscribe(self) {
        drop(self);
    }
}

impl Drop for TrackReceiver {
    fn drop(&mut self) {
        if let Some(reap) = self.reap.take() {
            self.durable.close();
            let _ = reap.try_send(());
        }
    }
}
