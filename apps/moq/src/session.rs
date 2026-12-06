use crate::{
    CONTROL_TRACK, Carrier, Error, Incoming, MAX_PRIORITY, Mapping, Options, PublishDoneCode,
    PublishDoneStatus, RESET_DELIVERY_TIMEOUT, Side, TrackEvent, TrackRequest,
    wire::{self, Body, Malformed, ReadError, Reader},
};
use bytes::{Bytes, BytesMut};
use futures_util::FutureExt;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::pending,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::{AbortHandle, JoinSet},
    time::{sleep, timeout},
};
use web_transport_trait::{Error as _, SendStream as _, Session};

const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_secs(1);
const DRAIN: Duration = Duration::from_millis(250);
const DONE_ACTIVE_INACTIVITY: Duration = Duration::from_secs(5);
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(30);
const GRACE: Duration = Duration::from_millis(250);
const FLUSH: Duration = Duration::from_secs(1);
const FLUSH_GRACE: Duration = Duration::from_millis(25);
const CONTROL_ALIAS: u64 = 0;
const WRITE_BYTES: usize = 16 * 1024;
const WRITE_OBJECTS: usize = 16;
const MAX_PENDING_ALIASES: usize = 64;
const MAX_CLOSED_HISTORY: usize = 256;

pub(crate) type OnClose = Box<dyn FnOnce(u16) + Send>;

pub(crate) struct Control<S: Session> {
    send: S::SendStream,
    reader: Reader<S::RecvStream>,
    peer_max: u64,
}

pub(crate) enum SessionCmd {
    Subscribe {
        local_id: u64,
        track: String,
        durable: mpsc::Sender<TrackEvent>,
        delta: mpsc::Sender<TrackEvent>,
        status: mpsc::UnboundedSender<TrackEvent>,
    },
    Unsubscribe {
        local_id: u64,
    },
}

pub(crate) enum TrackDecision {
    Accept {
        priority: u8,
        cmds: mpsc::UnboundedReceiver<PublishCmd>,
        abort_end: oneshot::Receiver<(PublishDoneCode, String)>,
        closed: watch::Sender<bool>,
    },
    Reject {
        code: u64,
        reason: String,
    },
}

pub(crate) enum PublishCmd {
    Frame(Bytes),
    OpenSubgroup {
        id: u64,
        priority: u8,
        cmds: mpsc::Receiver<Bytes>,
        reset: oneshot::Receiver<u32>,
    },
    End {
        code: PublishDoneCode,
        reason: String,
    },
}

fn send_order(moq_priority: u8) -> u8 {
    u8::MAX - moq_priority.min(MAX_PRIORITY)
}

pub(crate) async fn client_setup<S: Session>(
    session: &S,
    token: Option<&[u8]>,
) -> Result<Control<S>, Error> {
    let result = exchange(session, token).await;
    if let Err(Error::Protocol | Error::Transport(_)) = result
        && let Ok(error) = timeout(GRACE, session.closed()).await
        && let Incoming::Closed { code, .. } = closed_with(&error)
    {
        return Err(Error::Closed(code));
    }
    result
}

async fn exchange<S: Session>(session: &S, token: Option<&[u8]>) -> Result<Control<S>, Error> {
    timeout(SETUP_TIMEOUT, async {
        let (mut send, receive) = session.open_bi().await.map_err(transport_error)?;
        send.write_all(&wire::client_setup(token))
            .await
            .map_err(transport_error)?;
        let mut reader = Reader::new(receive);
        let (kind, body) = reader.message().await.map_err(read_error)?;
        if kind != wire::SERVER_SETUP {
            return Err(Error::Protocol);
        }
        let setup = wire::parse_setup(body).map_err(|Malformed| Error::Protocol)?;
        Ok(Control {
            send,
            reader,
            peer_max: setup.max_request,
        })
    })
    .await
    .map_err(|_| Error::Timeout)?
}

pub(crate) async fn server_setup<S: Session>(
    session: &S,
) -> Result<(Control<S>, Option<Vec<u8>>), Error> {
    timeout(SETUP_TIMEOUT, async {
        let (send, receive) = session.accept_bi().await.map_err(transport_error)?;
        let mut reader = Reader::new(receive);
        let (kind, body) = reader.message().await.map_err(read_error)?;
        if kind != wire::CLIENT_SETUP {
            return Err(Error::Protocol);
        }
        let setup = wire::parse_setup(body).map_err(|Malformed| Error::Protocol)?;
        Ok((
            Control {
                send,
                reader,
                peer_max: setup.max_request,
            },
            setup.token,
        ))
    })
    .await
    .map_err(|_| Error::Timeout)?
}

pub(crate) async fn respond<S: Session>(
    session: S,
    mut control: Control<S>,
    options: Options,
    on_close: Option<OnClose>,
) -> Result<Carrier, Error> {
    control
        .send
        .write_all(&wire::server_setup())
        .await
        .map_err(transport_error)?;
    let (ready, established) = oneshot::channel();
    let mut carrier = spawn(
        session,
        Side::Responder,
        control,
        options,
        None,
        1,
        None,
        on_close,
        ready,
    );
    match timeout(SETUP_TIMEOUT, established).await {
        Ok(Ok(Ok(mapping))) => {
            carrier.mapping = mapping;
            Ok(carrier)
        }
        Ok(Ok(Err(Incoming::Closed { code, .. }))) => Err(Error::Closed(code)),
        Ok(Ok(Err(_))) => Err(Error::Protocol),
        Ok(Err(_)) => Err(Error::Closed(None)),
        Err(_) => Err(Error::Timeout),
    }
}

pub(crate) async fn initiate<S: Session>(
    session: S,
    control: Control<S>,
    options: Options,
    on_close: Option<OnClose>,
) -> Result<Carrier, Error> {
    let (mapping, next_request_id, held_namespace) = if options.allow_tracks {
        if control.peer_max == 0 {
            return Err(Error::Protocol);
        }
        let result = negotiate_tracks(&session).await;
        if let Err(Error::Protocol | Error::Transport(_)) = result
            && let Ok(error) = timeout(GRACE, session.closed()).await
            && let Incoming::Closed { code, .. } = closed_with(&error)
        {
            return Err(Error::Closed(code));
        }
        let (mapping, held) = result?;
        (mapping, 2, held)
    } else {
        (Mapping::Legacy, 0, None)
    };
    let (ready, established) = oneshot::channel();
    let mut carrier = spawn(
        session,
        Side::Initiator,
        control,
        options,
        Some(mapping),
        next_request_id,
        held_namespace,
        on_close,
        ready,
    );
    match timeout(SETUP_TIMEOUT, established).await {
        Ok(Ok(Ok(mapping))) => {
            carrier.mapping = mapping;
            Ok(carrier)
        }
        Ok(Ok(Err(Incoming::Closed { code, .. }))) => Err(Error::Closed(code)),
        Ok(Ok(Err(_))) => Err(Error::Protocol),
        Ok(Err(_)) => Err(Error::Closed(None)),
        Err(_) => Err(Error::Timeout),
    }
}

async fn negotiate_tracks<S: Session>(
    session: &S,
) -> Result<(Mapping, Option<(S::SendStream, S::RecvStream)>), Error> {
    timeout(SETUP_TIMEOUT, async {
        let (mut send, receive) = session.open_bi().await.map_err(transport_error)?;
        send.write_all(&wire::subscribe_namespace(0, &wire::TRACKS_NAMESPACE_PARTS))
            .await
            .map_err(transport_error)?;
        let mut reader = Reader::new(receive);
        let (kind, body) = reader.message().await.map_err(read_error)?;
        match kind {
            wire::REQUEST_OK => {
                let mut body = Body(body);
                if body.varint().map_err(|Malformed| Error::Protocol)? != 0 {
                    return Err(Error::Protocol);
                }
                body.params().map_err(|Malformed| Error::Protocol)?;
                body.end().map_err(|Malformed| Error::Protocol)?;
                Ok((Mapping::Tracks, Some((send, reader.into_inner()))))
            }
            wire::REQUEST_ERROR => {
                let (id, _, _) =
                    wire::parse_request_error(Body(body)).map_err(|Malformed| Error::Protocol)?;
                if id != 0 {
                    return Err(Error::Protocol);
                }
                Ok((Mapping::Legacy, None))
            }
            _ => Err(Error::Protocol),
        }
    })
    .await
    .map_err(|_| Error::Timeout)?
}

pub(crate) fn reject<S: Session>(session: &S, code: u16, reason: &str) {
    session.close(u32::from(code) + 64, reason);
}

#[allow(clippy::too_many_arguments)]
fn spawn<S: Session>(
    session: S,
    side: Side,
    control: Control<S>,
    options: Options,
    initial_mapping: Option<Mapping>,
    next_request_id: u64,
    held_namespace: Option<(S::SendStream, S::RecvStream)>,
    on_close: Option<OnClose>,
    ready: oneshot::Sender<Result<Mapping, Incoming>>,
) -> Carrier {
    let (outgoing, queued) = mpsc::unbounded_channel();
    let (deliver, incoming) = mpsc::channel(2);
    let (commands_tx, commands_rx) = mpsc::unbounded_channel();
    let (track_requests_tx, track_requests_rx) = mpsc::unbounded_channel();
    let (close, requested) = oneshot::channel();
    let task = tokio::spawn(drive(Drive {
        session,
        side,
        control,
        options,
        initial_mapping,
        next_request_id,
        held_namespace,
        on_close,
        ready,
        queued,
        deliver,
        commands: commands_rx,
        track_requests: track_requests_tx,
        requested,
    }));
    Carrier {
        mapping: initial_mapping.unwrap_or(Mapping::Legacy),
        outgoing: Some(outgoing),
        incoming,
        commands: Some(commands_tx),
        track_requests: Some(track_requests_rx),
        next_local_sub: AtomicU64::new(1),
        close: Some(close),
        task: Some(task),
    }
}

struct Drive<S: Session> {
    session: S,
    side: Side,
    control: Control<S>,
    options: Options,
    initial_mapping: Option<Mapping>,
    next_request_id: u64,
    held_namespace: Option<(S::SendStream, S::RecvStream)>,
    on_close: Option<OnClose>,
    ready: oneshot::Sender<Result<Mapping, Incoming>>,
    queued: mpsc::UnboundedReceiver<Bytes>,
    deliver: mpsc::Sender<Incoming>,
    commands: mpsc::UnboundedReceiver<SessionCmd>,
    track_requests: mpsc::UnboundedSender<TrackRequest>,
    requested: oneshot::Receiver<(u16, String, oneshot::Sender<()>)>,
}

enum Stop {
    Failed,
    Oversized(u64),
    Transport,
    Closed(Incoming),
    Consumer,
}

struct PeerRequestWindow {
    granted: u64,
    next: u64,
}

struct PeerRequests {
    parity: u64,
    window: Mutex<PeerRequestWindow>,
    writes: mpsc::UnboundedSender<Bytes>,
}

impl PeerRequests {
    fn new(side: Side, writes: mpsc::UnboundedSender<Bytes>) -> Self {
        let parity = match side {
            Side::Initiator => 1,
            Side::Responder => 0,
        };
        Self {
            parity,
            window: Mutex::new(PeerRequestWindow {
                granted: wire::REQUEST_LIMIT,
                next: 0,
            }),
            writes,
        }
    }

    fn accept(&self, id: u64) -> Result<(), Malformed> {
        let mut window = self.window.lock().unwrap();
        if id % 2 != self.parity || id >= window.granted {
            return Err(Malformed);
        }
        window.next = window.next.max(id + 2);
        self.grant_locked(&mut window, false);
        Ok(())
    }

    fn grant_blocked(&self) {
        let mut window = self.window.lock().unwrap();
        self.grant_locked(&mut window, true);
    }

    fn grant_locked(&self, window: &mut PeerRequestWindow, blocked: bool) {
        if !blocked && window.granted.saturating_sub(window.next) >= wire::REQUEST_LIMIT / 2 {
            return;
        }
        let next_granted = window.next + wire::REQUEST_LIMIT;
        if next_granted <= window.granted {
            return;
        }
        window.granted = next_granted;
        let _ = self.writes.send(wire::max_request_id(next_granted));
    }
}

struct SubgroupHeader {
    alias: u64,
    subgroup: u64,
    extensions: bool,
}

enum UniEvent<R> {
    Header(SubgroupHeader, Reader<R>),
    MalformedHeader,
    TransportLost,
}

enum SubgroupOutcome {
    Ended,
    Reset,
    Oversized,
    Failed,
}

enum InternalEvent {
    ControlStop(Stop),
    SubgroupDone {
        req_id: u64,
        subgroup: u64,
        outcome: SubgroupOutcome,
    },
    FinalizeDone {
        req_id: u64,
        observed_activity: u64,
    },
    PublishedEnded {
        req_id: u64,
        done: Option<(PublishDoneCode, u64, String)>,
    },
}

struct QueuedSubscribe {
    local_id: u64,
    track: String,
    durable: mpsc::Sender<TrackEvent>,
    delta: mpsc::Sender<TrackEvent>,
    status: mpsc::UnboundedSender<TrackEvent>,
}

struct OutgoingSub {
    local_id: u64,
    alias: Option<u64>,
    durable: mpsc::Sender<TrackEvent>,
    delta: mpsc::Sender<TrackEvent>,
    status: mpsc::UnboundedSender<TrackEvent>,
    active_subgroups: HashMap<u64, AbortHandle>,
    finished_streams: u64,
    pending_done: Option<(PublishDoneStatus, String, u64)>,
    activity: Arc<AtomicU64>,
    done_timer: Option<AbortHandle>,
}

impl OutgoingSub {
    fn abort_all(&mut self) {
        if let Some(timer) = self.done_timer.take() {
            timer.abort();
        }
        for (_, handle) in self.active_subgroups.drain() {
            handle.abort();
        }
    }
}

struct Driver<S: Session> {
    session: S,
    side: Side,
    options: Options,
    mapping: Option<Mapping>,
    peer_max: u64,
    blocked_sent_for: Option<u64>,
    next_request_id: u64,
    next_alias: u64,
    peer_requests: Arc<PeerRequests>,
    writes: mpsc::UnboundedSender<Bytes>,
    control_req: Option<u64>,
    peer_control_sub: Option<u64>,
    control_subscribed_tx: Option<oneshot::Sender<()>>,
    control_accepted: bool,
    control_in_alias: Option<u64>,
    control_stream_started: bool,
    control_drain: Option<oneshot::Receiver<()>>,
    ready: Option<oneshot::Sender<Result<Mapping, Incoming>>>,
    deliver: mpsc::Sender<Incoming>,
    track_requests: mpsc::UnboundedSender<TrackRequest>,
    decision_tx: mpsc::UnboundedSender<(u64, TrackDecision)>,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
    tasks: JoinSet<()>,
    queued_subscribes: VecDeque<QueuedSubscribe>,
    local_to_req: HashMap<u64, u64>,
    outgoing_subs: HashMap<u64, OutgoingSub>,
    alias_to_req: HashMap<u64, u64>,
    pending_aliases: VecDeque<(SubgroupHeader, Reader<S::RecvStream>)>,
    closed_aliases: VecDeque<u64>,
    unsubscribed_reqs: VecDeque<u64>,
    pending_incoming: HashSet<u64>,
    published_tracks: HashMap<u64, oneshot::Sender<()>>,
}

impl<S: Session> Driver<S> {
    fn reap_tasks(&mut self) {
        while self.tasks.try_join_next().is_some() {}
    }

    fn write(&self, message: Bytes) -> Result<(), Malformed> {
        self.writes.send(message).map_err(|_| Malformed)
    }

    fn record_closed_alias(&mut self, alias: u64) {
        if !self.closed_aliases.contains(&alias) {
            if self.closed_aliases.len() >= MAX_CLOSED_HISTORY {
                self.closed_aliases.pop_front();
            }
            self.closed_aliases.push_back(alias);
        }
    }

    fn record_unsubscribed_req(&mut self, req_id: u64) {
        if self.unsubscribed_reqs.len() >= MAX_CLOSED_HISTORY {
            self.unsubscribed_reqs.pop_front();
        }
        self.unsubscribed_reqs.push_back(req_id);
    }

    fn check_ready(&mut self) {
        if let Some(mapping) = self.mapping
            && self.control_accepted
            && self.peer_control_sub.is_some()
            && let Some(ready) = self.ready.take()
        {
            let _ = ready.send(Ok(mapping));
        }
    }

    fn send_control_subscribe(&mut self, mapping: Mapping) -> Result<(), Malformed> {
        let req_id = self.next_request_id;
        if self.peer_max <= req_id {
            return Err(Malformed);
        }
        self.next_request_id += 2;
        self.control_req = Some(req_id);
        let track = match mapping {
            Mapping::Legacy => self.side.legacy_peer_track(),
            Mapping::Tracks => CONTROL_TRACK,
        };
        self.write(wire::subscribe(req_id, wire::namespace_for(mapping), track))
    }

    fn handle_control(&mut self, kind: u64, mut body: Body) -> Result<(), Malformed> {
        match kind {
            wire::SUBSCRIBE => self.handle_subscribe(body)?,
            wire::SUBSCRIBE_OK => self.handle_subscribe_ok(body)?,
            wire::REQUEST_ERROR => self.handle_request_error(body)?,
            wire::PUBLISH_DONE => self.handle_publish_done(body)?,
            wire::UNSUBSCRIBE => self.handle_unsubscribe(body)?,
            wire::MAX_REQUEST_ID => {
                let limit = wire::parse_max_request_id(body)?;
                self.peer_max = self.peer_max.max(limit);
                self.drain_queued_subscribes()?;
            }
            wire::REQUESTS_BLOCKED => {
                let _ = wire::parse_requests_blocked(body)?;
                self.peer_requests.grant_blocked();
            }
            wire::PUBLISH_NAMESPACE => {
                let id = body.varint()?;
                self.peer_requests.accept(id)?;
                let namespace = body.namespace()?;
                body.params()?;
                body.end()?;
                let accepted = wire::is_legacy_namespace(&namespace)
                    || (self.options.allow_tracks && wire::is_tracks_namespace(&namespace));
                if accepted {
                    self.write(wire::request_ok(id))?;
                } else {
                    self.write(wire::request_error(
                        id,
                        wire::DOES_NOT_EXIST,
                        "does not exist",
                    ))?;
                }
            }
            wire::FETCH | wire::PUBLISH | wire::TRACK_STATUS | wire::SUBSCRIBE_NAMESPACE => {
                let id = body.varint()?;
                self.peer_requests.accept(id)?;
                self.write(wire::request_error(
                    id,
                    wire::NOT_SUPPORTED,
                    "not supported",
                ))?;
            }
            wire::REQUEST_OK
            | wire::REQUEST_UPDATE
            | wire::PUBLISH_NAMESPACE_DONE
            | wire::PUBLISH_NAMESPACE_CANCEL
            | wire::GOAWAY
            | wire::FETCH_CANCEL
            | wire::UNSUBSCRIBE_NAMESPACE => {}
            _ => return Err(Malformed),
        }
        Ok(())
    }

    fn handle_subscribe(&mut self, mut body: Body) -> Result<(), Malformed> {
        let id = body.varint()?;
        self.peer_requests.accept(id)?;
        let namespace = body.namespace()?;
        let track = body.sized()?;
        let forward = body.params()?.into_iter().all(|(key, value)| {
            key != wire::PARAM_FORWARD || !matches!(value, wire::Param::Int(0))
        });
        body.end()?;

        match self.mapping {
            None => {
                let chosen = if self.options.allow_tracks
                    && wire::is_tracks_namespace(&namespace)
                    && track.as_ref() == CONTROL_TRACK.as_bytes()
                {
                    Some(Mapping::Tracks)
                } else if wire::is_legacy_namespace(&namespace)
                    && track.as_ref() == self.side.legacy_track().as_bytes()
                {
                    Some(Mapping::Legacy)
                } else {
                    None
                };
                let Some(chosen) = chosen else {
                    return self.write(wire::request_error(
                        id,
                        wire::DOES_NOT_EXIST,
                        "does not exist",
                    ));
                };
                if !forward {
                    return self.write(wire::request_error(
                        id,
                        wire::NOT_SUPPORTED,
                        "forward is required",
                    ));
                }
                self.mapping = Some(chosen);
                let subscribed = self.control_subscribed_tx.take().ok_or(Malformed)?;
                self.write(wire::subscribe_ok(id, CONTROL_ALIAS))?;
                let _ = subscribed.send(());
                self.peer_control_sub = Some(id);
                self.send_control_subscribe(chosen)?;
                self.check_ready();
                Ok(())
            }
            Some(Mapping::Legacy) => {
                if !wire::is_legacy_namespace(&namespace)
                    || track.as_ref() != self.side.legacy_track().as_bytes()
                {
                    return self.write(wire::request_error(
                        id,
                        wire::DOES_NOT_EXIST,
                        "does not exist",
                    ));
                }
                if !forward {
                    return self.write(wire::request_error(
                        id,
                        wire::NOT_SUPPORTED,
                        "forward is required",
                    ));
                }
                let subscribed = self.control_subscribed_tx.take().ok_or(Malformed)?;
                self.write(wire::subscribe_ok(id, CONTROL_ALIAS))?;
                let _ = subscribed.send(());
                self.peer_control_sub = Some(id);
                self.check_ready();
                Ok(())
            }
            Some(Mapping::Tracks) => {
                if !wire::is_tracks_namespace(&namespace) {
                    return self.write(wire::request_error(
                        id,
                        wire::DOES_NOT_EXIST,
                        "does not exist",
                    ));
                }
                if !forward {
                    return self.write(wire::request_error(
                        id,
                        wire::NOT_SUPPORTED,
                        "forward is required",
                    ));
                }
                if track.as_ref() == CONTROL_TRACK.as_bytes() {
                    let subscribed = self.control_subscribed_tx.take().ok_or(Malformed)?;
                    self.write(wire::subscribe_ok(id, CONTROL_ALIAS))?;
                    let _ = subscribed.send(());
                    self.peer_control_sub = Some(id);
                    self.check_ready();
                    return Ok(());
                }
                let Ok(name) = std::str::from_utf8(&track) else {
                    return self.write(wire::request_error(
                        id,
                        wire::DOES_NOT_EXIST,
                        "does not exist",
                    ));
                };
                if name.is_empty() {
                    return self.write(wire::request_error(
                        id,
                        wire::DOES_NOT_EXIST,
                        "does not exist",
                    ));
                }
                let (decision_tx, decision_rx) = oneshot::channel();
                let request = TrackRequest {
                    track: name.to_owned(),
                    decision: Some(decision_tx),
                };
                if self.track_requests.send(request).is_err() {
                    return self.write(wire::request_error(
                        id,
                        wire::DOES_NOT_EXIST,
                        "does not exist",
                    ));
                }
                self.pending_incoming.insert(id);
                self.reap_tasks();
                let forward_tx = self.decision_tx.clone();
                self.tasks.spawn(async move {
                    let decision = match decision_rx.await {
                        Ok(decision) => decision,
                        Err(_) => TrackDecision::Reject {
                            code: wire::DOES_NOT_EXIST,
                            reason: "does not exist".into(),
                        },
                    };
                    let _ = forward_tx.send((id, decision));
                });
                Ok(())
            }
        }
    }

    fn handle_subscribe_ok(&mut self, mut body: Body) -> Result<(), Malformed> {
        let req_id = body.varint()?;
        let alias = body.varint()?;
        let _ = body.params()?;
        if Some(req_id) == self.control_req {
            if self.control_accepted {
                return Err(Malformed);
            }
            self.control_accepted = true;
            self.control_in_alias = Some(alias);
            self.check_ready();
            return self.flush_pending_aliases_for_control(alias);
        }
        if self.mapping != Some(Mapping::Tracks) {
            return Err(Malformed);
        }
        let Some(sub) = self.outgoing_subs.get_mut(&req_id) else {
            if let Some(pos) = self.unsubscribed_reqs.iter().position(|id| *id == req_id) {
                self.unsubscribed_reqs.remove(pos);
            }
            return Ok(());
        };
        if sub.alias.is_some()
            || self.control_in_alias == Some(alias)
            || self.alias_to_req.contains_key(&alias)
        {
            self.fault_dynamic_track(req_id);
            return Ok(());
        }
        sub.alias = Some(alias);
        self.alias_to_req.insert(alias, req_id);
        if let Some(pos) = self.closed_aliases.iter().position(|a| *a == alias) {
            self.closed_aliases.remove(pos);
        }
        self.flush_pending_aliases_for_track(alias, req_id);
        Ok(())
    }

    fn handle_request_error(&mut self, body: Body) -> Result<(), Malformed> {
        let (req_id, code, reason) = wire::parse_request_error(body)?;
        if Some(req_id) == self.control_req {
            return Err(Malformed);
        }
        if let Some(mut sub) = self.outgoing_subs.remove(&req_id) {
            self.local_to_req.remove(&sub.local_id);
            if let Some(alias) = sub.alias {
                self.alias_to_req.remove(&alias);
                self.record_closed_alias(alias);
            }
            sub.abort_all();
            let _ = sub.status.send(TrackEvent::Rejected { code, reason });
        }
        Ok(())
    }

    fn handle_publish_done(&mut self, body: Body) -> Result<(), Malformed> {
        let (req_id, code, stream_count, reason) = wire::parse_publish_done(body)?;
        if Some(req_id) == self.control_req {
            return Err(Malformed);
        }
        let status = PublishDoneStatus::from_code(code);
        let immediate = match self.outgoing_subs.get(&req_id) {
            None => return Ok(()),
            Some(sub) => {
                status != PublishDoneStatus::Known(PublishDoneCode::TrackEnded)
                    || sub.finished_streams >= stream_count
            }
        };
        if immediate {
            if let Some(mut sub) = self.outgoing_subs.remove(&req_id) {
                self.local_to_req.remove(&sub.local_id);
                if let Some(alias) = sub.alias {
                    self.alias_to_req.remove(&alias);
                    self.record_closed_alias(alias);
                }
                sub.abort_all();
                let _ = sub.status.send(TrackEvent::Done {
                    code: status,
                    reason,
                });
            }
        } else if let Some(sub) = self.outgoing_subs.get_mut(&req_id) {
            sub.pending_done = Some((status, reason, stream_count));
            self.schedule_pending_done(req_id);
        }
        Ok(())
    }

    fn schedule_pending_done(&mut self, req_id: u64) {
        let Some((observed_activity, delay)) = self.outgoing_subs.get_mut(&req_id).map(|sub| {
            if let Some(timer) = sub.done_timer.take() {
                timer.abort();
            }
            let delay = if sub.active_subgroups.contains_key(&0) {
                DONE_ACTIVE_INACTIVITY
            } else {
                DRAIN
            };
            (sub.activity.load(Ordering::Acquire), delay)
        }) else {
            return;
        };
        let internal_tx = self.internal_tx.clone();
        self.reap_tasks();
        let timer = self.tasks.spawn(async move {
            sleep(delay).await;
            let _ = internal_tx.send(InternalEvent::FinalizeDone {
                req_id,
                observed_activity,
            });
        });
        if let Some(sub) = self.outgoing_subs.get_mut(&req_id) {
            sub.done_timer = Some(timer);
        } else {
            timer.abort();
        }
    }

    fn handle_unsubscribe(&mut self, body: Body) -> Result<(), Malformed> {
        let req_id = wire::parse_unsubscribe(body)?;
        if Some(req_id) == self.peer_control_sub {
            return Err(Malformed);
        }
        self.pending_incoming.remove(&req_id);
        if let Some(unsub_tx) = self.published_tracks.remove(&req_id) {
            let _ = unsub_tx.send(());
        }
        Ok(())
    }

    fn handle_session_cmd(&mut self, cmd: SessionCmd) -> Result<(), Malformed> {
        match cmd {
            SessionCmd::Subscribe {
                local_id,
                track,
                durable,
                delta,
                status,
            } => {
                self.queued_subscribes.push_back(QueuedSubscribe {
                    local_id,
                    track,
                    durable,
                    delta,
                    status,
                });
                self.drain_queued_subscribes()?;
            }
            SessionCmd::Unsubscribe { local_id } => {
                if let Some(pos) = self
                    .queued_subscribes
                    .iter()
                    .position(|queued| queued.local_id == local_id)
                {
                    self.queued_subscribes.remove(pos);
                    return Ok(());
                }
                if let Some(req_id) = self.local_to_req.remove(&local_id)
                    && let Some(mut sub) = self.outgoing_subs.remove(&req_id)
                {
                    if let Some(alias) = sub.alias {
                        self.alias_to_req.remove(&alias);
                        self.record_closed_alias(alias);
                    } else {
                        self.record_unsubscribed_req(req_id);
                    }
                    sub.abort_all();
                    let _ = self.write(wire::unsubscribe(req_id));
                }
            }
        }
        Ok(())
    }

    fn drain_queued_subscribes(&mut self) -> Result<(), Malformed> {
        if self.mapping != Some(Mapping::Tracks) {
            return Ok(());
        }
        while !self.queued_subscribes.is_empty() {
            if self.next_request_id >= self.peer_max {
                if self.blocked_sent_for != Some(self.peer_max) {
                    self.blocked_sent_for = Some(self.peer_max);
                    self.write(wire::requests_blocked(self.peer_max))?;
                }
                break;
            }
            let queued = self.queued_subscribes.pop_front().unwrap();
            let req_id = self.next_request_id;
            self.next_request_id += 2;
            self.local_to_req.insert(queued.local_id, req_id);
            self.outgoing_subs.insert(
                req_id,
                OutgoingSub {
                    local_id: queued.local_id,
                    alias: None,
                    durable: queued.durable,
                    delta: queued.delta,
                    status: queued.status,
                    active_subgroups: HashMap::new(),
                    finished_streams: 0,
                    pending_done: None,
                    activity: Arc::new(AtomicU64::new(0)),
                    done_timer: None,
                },
            );
            self.write(wire::subscribe(
                req_id,
                &wire::TRACKS_NAMESPACE_PARTS,
                &queued.track,
            ))?;
        }
        Ok(())
    }

    fn handle_track_decision(
        &mut self,
        req_id: u64,
        decision: TrackDecision,
    ) -> Result<(), Malformed> {
        if !self.pending_incoming.remove(&req_id) {
            if let TrackDecision::Accept { closed, .. } = decision {
                let _ = closed.send(true);
            }
            return Ok(());
        }
        match decision {
            TrackDecision::Reject { code, reason } => {
                self.write(wire::request_error(req_id, code, &reason))?;
            }
            TrackDecision::Accept {
                priority,
                cmds,
                abort_end,
                closed,
            } => {
                let alias = self.next_alias;
                self.next_alias += 1;
                self.write(wire::subscribe_ok(req_id, alias))?;
                let (unsub_tx, unsub_rx) = oneshot::channel();
                self.published_tracks.insert(req_id, unsub_tx);
                self.reap_tasks();
                let session = self.session.clone();
                let internal_tx = self.internal_tx.clone();
                self.tasks.spawn(run_track_publisher(
                    session,
                    req_id,
                    alias,
                    priority,
                    cmds,
                    abort_end,
                    unsub_rx,
                    closed,
                    internal_tx,
                ));
            }
        }
        Ok(())
    }

    fn handle_uni_event(&mut self, event: UniEvent<S::RecvStream>) -> Result<(), Stop> {
        match event {
            UniEvent::TransportLost => Err(Stop::Transport),
            UniEvent::MalformedHeader => {
                if self.mapping == Some(Mapping::Tracks) {
                    Ok(())
                } else {
                    Err(Stop::Failed)
                }
            }
            UniEvent::Header(hdr, reader) => self.route_uni_stream(hdr, reader),
        }
    }

    fn route_uni_stream(
        &mut self,
        hdr: SubgroupHeader,
        reader: Reader<S::RecvStream>,
    ) -> Result<(), Stop> {
        if self.control_in_alias == Some(hdr.alias) {
            return self.start_control_stream(hdr, reader);
        }
        if self.mapping == Some(Mapping::Legacy) {
            if self.control_in_alias.is_some() {
                return Err(Stop::Failed);
            }
            if self.pending_aliases.len() >= MAX_PENDING_ALIASES {
                return Err(Stop::Failed);
            }
            self.pending_aliases.push_back((hdr, reader));
            return Ok(());
        }
        if let Some(&req_id) = self.alias_to_req.get(&hdr.alias) {
            self.start_dynamic_subgroup(req_id, hdr, reader);
            return Ok(());
        }
        if self.closed_aliases.contains(&hdr.alias) {
            return Ok(());
        }
        if self.pending_aliases.len() >= MAX_PENDING_ALIASES {
            self.pending_aliases.pop_front();
        }
        self.pending_aliases.push_back((hdr, reader));
        Ok(())
    }

    fn flush_pending_aliases_for_control(&mut self, alias: u64) -> Result<(), Malformed> {
        let mut remaining = VecDeque::with_capacity(self.pending_aliases.len());
        let mut matched = Vec::new();
        while let Some((hdr, reader)) = self.pending_aliases.pop_front() {
            if hdr.alias == alias {
                matched.push((hdr, reader));
            } else {
                remaining.push_back((hdr, reader));
            }
        }
        self.pending_aliases = remaining;
        if self.mapping == Some(Mapping::Legacy) && !self.pending_aliases.is_empty() {
            return Err(Malformed);
        }
        for (hdr, reader) in matched {
            if self.start_control_stream(hdr, reader).is_err() {
                return Err(Malformed);
            }
        }
        Ok(())
    }

    fn flush_pending_aliases_for_track(&mut self, alias: u64, req_id: u64) {
        let mut remaining = VecDeque::with_capacity(self.pending_aliases.len());
        let mut matched = Vec::new();
        while let Some((hdr, reader)) = self.pending_aliases.pop_front() {
            if hdr.alias == alias {
                matched.push((hdr, reader));
            } else {
                remaining.push_back((hdr, reader));
            }
        }
        self.pending_aliases = remaining;
        for (hdr, reader) in matched {
            self.start_dynamic_subgroup(req_id, hdr, reader);
        }
    }

    fn start_control_stream(
        &mut self,
        hdr: SubgroupHeader,
        reader: Reader<S::RecvStream>,
    ) -> Result<(), Stop> {
        if self.control_stream_started || hdr.subgroup != 0 {
            return Err(Stop::Failed);
        }
        self.control_stream_started = true;
        let (drain_tx, drain_rx) = oneshot::channel();
        self.control_drain = Some(drain_rx);
        let deliver = self.deliver.clone();
        let cap = self.options.cap;
        let internal_tx = self.internal_tx.clone();
        self.reap_tasks();
        self.tasks.spawn(async move {
            let stop = read_control_stream(reader, hdr.extensions, cap, deliver).await;
            let _ = drain_tx.send(());
            let _ = internal_tx.send(InternalEvent::ControlStop(stop));
        });
        Ok(())
    }

    fn start_dynamic_subgroup(
        &mut self,
        req_id: u64,
        hdr: SubgroupHeader,
        reader: Reader<S::RecvStream>,
    ) {
        let Some(sub) = self.outgoing_subs.get_mut(&req_id) else {
            return;
        };
        if sub.active_subgroups.contains_key(&hdr.subgroup) {
            self.fault_dynamic_track(req_id);
            return;
        }
        let target = if hdr.subgroup == 0 {
            sub.durable.clone()
        } else {
            sub.delta.clone()
        };
        let activity = sub.activity.clone();
        activity.fetch_add(1, Ordering::Release);
        let reschedule = hdr.subgroup == 0 && sub.pending_done.is_some();
        let cap = self.options.cap;
        let internal_tx = self.internal_tx.clone();
        self.reap_tasks();
        let handle = self.tasks.spawn(async move {
            let outcome =
                read_dynamic_subgroup(reader, hdr.subgroup, hdr.extensions, cap, target, activity)
                    .await;
            let _ = internal_tx.send(InternalEvent::SubgroupDone {
                req_id,
                subgroup: hdr.subgroup,
                outcome,
            });
        });
        if let Some(sub) = self.outgoing_subs.get_mut(&req_id) {
            sub.active_subgroups.insert(hdr.subgroup, handle);
        }
        if reschedule {
            self.schedule_pending_done(req_id);
        }
    }

    fn fault_dynamic_track(&mut self, req_id: u64) {
        if let Some(mut sub) = self.outgoing_subs.remove(&req_id) {
            self.local_to_req.remove(&sub.local_id);
            if let Some(alias) = sub.alias {
                self.alias_to_req.remove(&alias);
                self.record_closed_alias(alias);
            } else {
                self.record_unsubscribed_req(req_id);
            }
            sub.abort_all();
            let _ = self.write(wire::unsubscribe(req_id));
            let _ = sub.status.send(TrackEvent::Failed);
        }
    }

    fn handle_internal(&mut self, event: InternalEvent) -> Result<(), Stop> {
        match event {
            InternalEvent::ControlStop(stop) => return Err(stop),
            InternalEvent::SubgroupDone {
                req_id,
                subgroup,
                outcome,
            } => match outcome {
                SubgroupOutcome::Failed => {
                    self.fault_dynamic_track(req_id);
                }
                SubgroupOutcome::Ended | SubgroupOutcome::Reset | SubgroupOutcome::Oversized => {
                    let (finalize, reschedule) = if let Some(sub) =
                        self.outgoing_subs.get_mut(&req_id)
                    {
                        sub.active_subgroups.remove(&subgroup);
                        sub.finished_streams += 1;
                        sub.activity.fetch_add(1, Ordering::Release);
                        let finalize = sub
                            .pending_done
                            .as_ref()
                            .is_some_and(|(_, _, count)| sub.finished_streams >= *count);
                        let reschedule = !finalize && subgroup == 0 && sub.pending_done.is_some();
                        (finalize, reschedule)
                    } else {
                        (false, false)
                    };
                    if finalize {
                        self.finalize_pending_done(req_id);
                    } else if reschedule {
                        self.schedule_pending_done(req_id);
                    }
                }
            },
            InternalEvent::FinalizeDone {
                req_id,
                observed_activity,
            } => {
                let Some(sub) = self.outgoing_subs.get(&req_id) else {
                    return Ok(());
                };
                if sub.pending_done.is_none() {
                    return Ok(());
                }
                if sub.activity.load(Ordering::Acquire) != observed_activity {
                    self.schedule_pending_done(req_id);
                } else {
                    self.finalize_pending_done(req_id);
                }
            }
            InternalEvent::PublishedEnded { req_id, done } => {
                self.published_tracks.remove(&req_id);
                if let Some((code, stream_count, reason)) = done {
                    let _ = self.write(wire::publish_done(
                        req_id,
                        code.as_u64(),
                        stream_count,
                        &reason,
                    ));
                }
            }
        }
        Ok(())
    }

    fn finalize_pending_done(&mut self, req_id: u64) {
        if let Some(mut sub) = self.outgoing_subs.remove(&req_id) {
            self.local_to_req.remove(&sub.local_id);
            if let Some(alias) = sub.alias {
                self.alias_to_req.remove(&alias);
                self.record_closed_alias(alias);
            }
            sub.abort_all();
            if let Some((code, reason, _)) = sub.pending_done.take() {
                let _ = sub.status.send(TrackEvent::Done { code, reason });
            }
        }
    }
}

async fn drive<S: Session>(drive: Drive<S>) {
    let Drive {
        session,
        side,
        control,
        options,
        initial_mapping,
        next_request_id,
        held_namespace: _held_namespace,
        on_close,
        ready,
        mut queued,
        deliver,
        mut commands,
        track_requests,
        mut requested,
    } = drive;

    let (subscribed_tx, subscription) = oneshot::channel();
    let (closing, closed) = watch::channel(false);
    let (drained, mut flushed) = oneshot::channel();
    let (writes, pending_writes) = mpsc::unbounded_channel();
    let (decision_tx, mut decisions) = mpsc::unbounded_channel();
    let (internal_tx, mut internals) = mpsc::unbounded_channel();
    let (uni_tx, mut unis) = mpsc::unbounded_channel();
    let peer_requests = Arc::new(PeerRequests::new(side, writes.clone()));

    let mut driver = Driver {
        session: session.clone(),
        side,
        options,
        mapping: initial_mapping,
        peer_max: control.peer_max,
        blocked_sent_for: None,
        next_request_id,
        next_alias: 1,
        peer_requests: peer_requests.clone(),
        writes,
        control_req: None,
        peer_control_sub: None,
        control_subscribed_tx: Some(subscribed_tx),
        control_accepted: false,
        control_in_alias: None,
        control_stream_started: false,
        control_drain: None,
        ready: Some(ready),
        deliver: deliver.clone(),
        track_requests,
        decision_tx,
        internal_tx,
        tasks: JoinSet::new(),
        queued_subscribes: VecDeque::new(),
        local_to_req: HashMap::new(),
        outgoing_subs: HashMap::new(),
        alias_to_req: HashMap::new(),
        pending_aliases: VecDeque::new(),
        closed_aliases: VecDeque::new(),
        unsubscribed_reqs: VecDeque::new(),
        pending_incoming: HashSet::new(),
        published_tracks: HashMap::new(),
    };

    if let Some(mapping) = initial_mapping
        && driver.send_control_subscribe(mapping).is_err()
    {
        if let Some(ready) = driver.ready.take() {
            let _ = ready.send(Err(Incoming::Failed));
        }
        return;
    }

    let Control {
        send, mut reader, ..
    } = control;
    let mut writer = Box::pin(write_control(send, pending_writes).fuse());
    let mut publish = Box::pin(
        publish_control(session.clone(), subscription, &mut queued, closed, drained).fuse(),
    );
    let mut namespaces =
        Box::pin(accept_namespaces(session.clone(), peer_requests, options.allow_tracks).fuse());
    let mut uni_acceptor = Box::pin(accept_unis(session.clone(), uni_tx).fuse());

    let (stop, control_receive_done) = loop {
        tokio::select! {
            message = reader.message() => match message {
                Ok((kind, body)) => {
                    if driver.handle_control(kind, Body(body)).is_err() {
                        break (Stop::Failed, false);
                    }
                }
                Err(error) => break (read_stop(error), false),
            },
            stop = &mut writer => break (stop, false),
            stop = &mut publish => break (stop, false),
            stop = &mut namespaces => break (stop, false),
            stop = &mut uni_acceptor => break (stop, false),
            Some(uni) = unis.recv() => {
                if let Err(stop) = driver.handle_uni_event(uni) {
                    break (stop, false);
                }
            },
            Some(cmd) = commands.recv() => {
                if driver.handle_session_cmd(cmd).is_err() {
                    break (Stop::Failed, false);
                }
            },
            Some((req_id, decision)) = decisions.recv() => {
                if driver.handle_track_decision(req_id, decision).is_err() {
                    break (Stop::Failed, false);
                }
            },
            Some(event) = internals.recv() => {
                let is_control = matches!(event, InternalEvent::ControlStop(_));
                if let Err(stop) = driver.handle_internal(event) {
                    break (stop, is_control);
                }
            },
            error = session.closed() => break (Stop::Closed(closed_with(&error)), false),
            request = &mut requested => {
                let Ok((code, reason, done)) = request else { return };
                let _ = closing.send(true);
                let subscribed = tokio::select! {
                    result = &mut flushed => result.unwrap_or(false),
                    _ = &mut publish => false,
                    _ = sleep(FLUSH) => false,
                };
                if subscribed {
                    sleep(FLUSH_GRACE).await;
                }
                if let Some(on_close) = on_close {
                    on_close(code);
                }
                session.close(u32::from(code) + 64, &reason);
                let _ = done.send(());
                return;
            }
        }
    };

    let closed = match stop {
        Stop::Consumer => return,
        Stop::Failed => match timeout(GRACE, session.closed()).await {
            Ok(error) => Ok(closed_with(&error)),
            Err(_) => Err(Incoming::Failed),
        },
        Stop::Oversized(length) => Err(Incoming::Oversized(length)),
        Stop::Closed(terminal) => Ok(terminal),
        Stop::Transport => match timeout(SETTLE, session.closed()).await {
            Ok(error) => Ok(closed_with(&error)),
            Err(_) => Err(Incoming::Failed),
        },
    };
    let terminal = match closed {
        Ok(terminal) => {
            if !control_receive_done && let Some(drain) = driver.control_drain.take() {
                let _ = timeout(DRAIN, drain).await;
            }
            terminal
        }
        Err(terminal) => terminal,
    };
    match driver.ready.take() {
        Some(ready) => {
            let _ = ready.send(Err(terminal));
        }
        None => {
            if let Err(mpsc::error::TrySendError::Full(terminal)) = deliver.try_send(terminal) {
                let _ = timeout(GRACE, deliver.send(terminal)).await;
            }
        }
    }
}

fn closed_with<E: web_transport_trait::Error>(error: &E) -> Incoming {
    match error.session_error() {
        Some((code, reason)) => Incoming::Closed {
            code: code
                .checked_sub(64)
                .and_then(|code| u16::try_from(code).ok()),
            reason,
        },
        None => Incoming::Closed {
            code: None,
            reason: String::new(),
        },
    }
}

async fn write_control<W: web_transport_trait::SendStream>(
    mut send: W,
    mut writes: mpsc::UnboundedReceiver<Bytes>,
) -> Stop {
    while let Some(message) = writes.recv().await {
        if let Err(error) = send.write_all(&message).await {
            return transport_stop(error);
        }
    }
    pending().await
}

async fn publish_control<S: Session>(
    session: S,
    subscription: oneshot::Receiver<()>,
    queued: &mut mpsc::UnboundedReceiver<Bytes>,
    mut closing: watch::Receiver<bool>,
    drained: oneshot::Sender<bool>,
) -> Stop {
    tokio::select! {
        result = subscription => if result.is_err() { return pending().await },
        _ = async { closing.wait_for(|closing| *closing).await.is_ok() } => {
            let _ = drained.send(false);
            return pending().await;
        }
    }
    let mut stream = match session.open_uni().await {
        Ok(stream) => stream,
        Err(error) => return transport_stop(error),
    };
    stream.set_priority(send_order(0));
    if let Err(error) = stream
        .write_all(&wire::subgroup_header(CONTROL_ALIAS, 0, 0))
        .await
    {
        return transport_stop(error);
    }
    while let Some(mut frame) = queued.recv().await {
        let mut batch = BytesMut::new();
        let mut objects = 0;
        let separate_payload = loop {
            wire::object_header(&mut batch, frame.len());
            if frame.len() > WRITE_BYTES.saturating_sub(batch.len()) {
                break Some(frame);
            }
            batch.extend_from_slice(&frame);
            objects += 1;
            if objects == WRITE_OBJECTS || batch.len() >= WRITE_BYTES {
                break None;
            }
            match queued.try_recv() {
                Ok(next) => frame = next,
                Err(_) => break None,
            }
        };
        if let Err(error) = stream.write_chunk(batch.freeze()).await {
            return transport_stop(error);
        }
        if let Some(payload) = separate_payload
            && let Err(error) = stream.write_chunk(payload).await
        {
            return transport_stop(error);
        }
    }
    let _ = drained.send(true);
    pending().await
}

async fn recv_oneshot<T>(receiver: &mut Option<oneshot::Receiver<T>>) -> T {
    match receiver {
        Some(rx) => match rx.await {
            Ok(value) => {
                *receiver = None;
                value
            }
            Err(_) => {
                *receiver = None;
                pending().await
            }
        },
        None => pending().await,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_track_publisher<S: Session>(
    session: S,
    req_id: u64,
    alias: u64,
    priority: u8,
    mut cmds: mpsc::UnboundedReceiver<PublishCmd>,
    abort_end: oneshot::Receiver<(PublishDoneCode, String)>,
    unsub: oneshot::Receiver<()>,
    closed: watch::Sender<bool>,
    internal_tx: mpsc::UnboundedSender<InternalEvent>,
) {
    let mut abort_end = Some(abort_end);
    let mut unsub = Some(unsub);
    let stream_count = Arc::new(AtomicU64::new(0));
    let (cancel_subgroups_tx, cancel_subgroups_rx) = watch::channel(false);
    let mut subgroup_tasks: JoinSet<()> = JoinSet::new();
    let mut stream: Option<S::SendStream> = None;

    let done = loop {
        while subgroup_tasks.try_join_next().is_some() {}
        let cmd = tokio::select! {
            biased;
            () = recv_oneshot(&mut unsub) => {
                if let Some(mut stream) = stream.take() {
                    stream.reset(0);
                }
                let _ = cancel_subgroups_tx.send(true);
                break None;
            }
            (code, reason) = recv_oneshot(&mut abort_end) => {
                if let Some(mut stream) = stream.take() {
                    stream.reset(0);
                }
                let _ = cancel_subgroups_tx.send(true);
                break Some((code, reason));
            }
            cmd = cmds.recv() => match cmd {
                Some(cmd) => cmd,
                None => {
                    if let Some(mut stream) = stream.take() {
                        let _ = stream.finish();
                    }
                    break Some((PublishDoneCode::TrackEnded, String::new()));
                }
            },
        };

        match cmd {
            PublishCmd::OpenSubgroup {
                id,
                priority: sub_priority,
                cmds: sub_cmds,
                reset,
            } => {
                let session = session.clone();
                let stream_count = stream_count.clone();
                let cancel = cancel_subgroups_rx.clone();
                let drain = closed.subscribe();
                subgroup_tasks.spawn(run_subgroup_publisher(
                    session,
                    alias,
                    id,
                    sub_priority,
                    sub_cmds,
                    reset,
                    cancel,
                    drain,
                    stream_count,
                ));
            }
            PublishCmd::End { code, reason } => {
                if let Some(mut stream) = stream.take() {
                    let _ = stream.finish();
                }
                break Some((code, reason));
            }
            PublishCmd::Frame(frame) => {
                if stream.is_none() {
                    let opened = tokio::select! {
                        biased;
                        () = recv_oneshot(&mut unsub) => break None,
                        (code, reason) = recv_oneshot(&mut abort_end) => break Some((code, reason)),
                        opened = session.open_uni() => match opened {
                            Ok(mut s) => {
                                s.set_priority(send_order(priority));
                                stream_count.fetch_add(1, Ordering::AcqRel);
                                let header = wire::subgroup_header(alias, 0, priority);
                                let wrote = tokio::select! {
                                    biased;
                                    () = recv_oneshot(&mut unsub) => {
                                        s.reset(0);
                                        break None;
                                    }
                                    (code, reason) = recv_oneshot(&mut abort_end) => {
                                        s.reset(0);
                                        break Some((code, reason));
                                    }
                                    res = s.write_all(&header) => res,
                                };
                                if wrote.is_err() {
                                    s.reset(0);
                                    break Some((PublishDoneCode::InternalError, "stream write failed".into()));
                                }
                                s
                            }
                            Err(_) => break None,
                        }
                    };
                    stream = Some(opened);
                }
                let s = stream.as_mut().unwrap();
                let mut batch = BytesMut::new();
                let mut objects = 0;
                let mut current = frame;
                let mut trailing_cmd: Option<PublishCmd> = None;
                let separate_payload = loop {
                    wire::object_header(&mut batch, current.len());
                    if current.len() > WRITE_BYTES.saturating_sub(batch.len()) {
                        break Some(current);
                    }
                    batch.extend_from_slice(&current);
                    objects += 1;
                    if objects == WRITE_OBJECTS || batch.len() >= WRITE_BYTES {
                        break None;
                    }
                    match cmds.try_recv() {
                        Ok(PublishCmd::Frame(next)) => current = next,
                        Ok(other) => {
                            trailing_cmd = Some(other);
                            break None;
                        }
                        Err(_) => break None,
                    }
                };
                let write_res = tokio::select! {
                    biased;
                    () = recv_oneshot(&mut unsub) => {
                        s.reset(0);
                        let _ = cancel_subgroups_tx.send(true);
                        break None;
                    }
                    (code, reason) = recv_oneshot(&mut abort_end) => {
                        s.reset(0);
                        let _ = cancel_subgroups_tx.send(true);
                        break Some((code, reason));
                    }
                    res = s.write_chunk(batch.freeze()) => res,
                };
                if write_res.is_err() {
                    if let Some(mut s) = stream.take() {
                        s.reset(0);
                    }
                    let _ = cancel_subgroups_tx.send(true);
                    break Some((PublishDoneCode::InternalError, "stream write failed".into()));
                }
                if let Some(payload) = separate_payload {
                    let write_res = tokio::select! {
                        biased;
                        () = recv_oneshot(&mut unsub) => {
                            s.reset(0);
                            let _ = cancel_subgroups_tx.send(true);
                            break None;
                        }
                        (code, reason) = recv_oneshot(&mut abort_end) => {
                            s.reset(0);
                            let _ = cancel_subgroups_tx.send(true);
                            break Some((code, reason));
                        }
                        res = s.write_chunk(payload) => res,
                    };
                    if write_res.is_err() {
                        if let Some(mut s) = stream.take() {
                            s.reset(0);
                        }
                        let _ = cancel_subgroups_tx.send(true);
                        break Some((PublishDoneCode::InternalError, "stream write failed".into()));
                    }
                }
                if let Some(other) = trailing_cmd {
                    match other {
                        PublishCmd::OpenSubgroup {
                            id,
                            priority: sub_priority,
                            cmds: sub_cmds,
                            reset,
                        } => {
                            let session = session.clone();
                            let stream_count = stream_count.clone();
                            let cancel = cancel_subgroups_rx.clone();
                            let drain = closed.subscribe();
                            subgroup_tasks.spawn(run_subgroup_publisher(
                                session,
                                alias,
                                id,
                                sub_priority,
                                sub_cmds,
                                reset,
                                cancel,
                                drain,
                                stream_count,
                            ));
                        }
                        PublishCmd::End { code, reason } => {
                            if let Some(mut s) = stream.take() {
                                let _ = s.finish();
                            }
                            break Some((code, reason));
                        }
                        PublishCmd::Frame(_) => unreachable!(),
                    }
                }
            }
        }
    };

    let _ = closed.send(true);
    let graceful = matches!(done, Some((PublishDoneCode::TrackEnded, _)));
    if graceful {
        let drain = async { while subgroup_tasks.join_next().await.is_some() {} };
        if timeout(FLUSH, drain).await.is_err() {
            let _ = cancel_subgroups_tx.send(true);
            while subgroup_tasks.join_next().await.is_some() {}
        }
    } else {
        let _ = cancel_subgroups_tx.send(true);
        while subgroup_tasks.join_next().await.is_some() {}
    }
    let done = done.map(|(code, reason)| (code, stream_count.load(Ordering::Acquire), reason));
    let _ = internal_tx.send(InternalEvent::PublishedEnded { req_id, done });
}

#[allow(clippy::too_many_arguments)]
async fn run_subgroup_publisher<S: Session>(
    session: S,
    alias: u64,
    subgroup: u64,
    priority: u8,
    cmds: mpsc::Receiver<Bytes>,
    reset: oneshot::Receiver<u32>,
    cancel: watch::Receiver<bool>,
    drain: watch::Receiver<bool>,
    stream_count: Arc<AtomicU64>,
) {
    run_subgroup_publisher_with_timeout(
        session,
        alias,
        subgroup,
        priority,
        cmds,
        reset,
        cancel,
        drain,
        stream_count,
        DELIVERY_TIMEOUT,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn run_subgroup_publisher_with_timeout<S: Session>(
    session: S,
    alias: u64,
    subgroup: u64,
    priority: u8,
    mut cmds: mpsc::Receiver<Bytes>,
    reset: oneshot::Receiver<u32>,
    mut cancel: watch::Receiver<bool>,
    mut drain: watch::Receiver<bool>,
    stream_count: Arc<AtomicU64>,
    delivery_timeout: Duration,
) {
    let mut reset = Some(reset);
    let mut stream = tokio::select! {
        biased;
        _ = recv_oneshot(&mut reset) => return,
        _ = cancel.wait_for(|cancelled| *cancelled) => return,
        opened = timeout(delivery_timeout, session.open_uni()) => match opened {
            Ok(Ok(stream)) => stream,
            Ok(Err(_)) | Err(_) => return,
        }
    };
    stream.set_priority(send_order(priority));
    stream_count.fetch_add(1, Ordering::AcqRel);
    let header = wire::subgroup_header(alias, subgroup, priority);
    let wrote = tokio::select! {
        biased;
        code = recv_oneshot(&mut reset) => {
            stream.reset(code);
            return;
        }
        _ = cancel.wait_for(|cancelled| *cancelled) => {
            stream.reset(0);
            return;
        }
        res = timeout(delivery_timeout, stream.write_all(&header)) => res,
    };
    match wrote {
        Ok(Ok(())) => {}
        Ok(Err(_)) => {
            stream.reset(0);
            return;
        }
        Err(_) => {
            stream.reset(RESET_DELIVERY_TIMEOUT);
            return;
        }
    }

    loop {
        let frame = tokio::select! {
            biased;
            code = recv_oneshot(&mut reset) => {
                stream.reset(code);
                return;
            }
            _ = cancel.wait_for(|cancelled| *cancelled) => {
                stream.reset(0);
                return;
            }
            cmd = cmds.recv() => match cmd {
                Some(frame) => frame,
                None => {
                    let _ = stream.finish();
                    return;
                }
            },
            _ = drain.wait_for(|closed| *closed) => {
                match cmds.try_recv() {
                    Ok(frame) => frame,
                    Err(_) => {
                        let _ = stream.finish();
                        return;
                    }
                }
            }
        };
        let mut batch = BytesMut::new();
        let mut objects = 0;
        let mut current = frame;
        let separate_payload = loop {
            wire::object_header(&mut batch, current.len());
            if current.len() > WRITE_BYTES.saturating_sub(batch.len()) {
                break Some(current);
            }
            batch.extend_from_slice(&current);
            objects += 1;
            if objects == WRITE_OBJECTS || batch.len() >= WRITE_BYTES {
                break None;
            }
            match cmds.try_recv() {
                Ok(next) => current = next,
                Err(_) => break None,
            }
        };
        let write_res = tokio::select! {
            biased;
            code = recv_oneshot(&mut reset) => {
                stream.reset(code);
                return;
            }
            _ = cancel.wait_for(|cancelled| *cancelled) => {
                stream.reset(0);
                return;
            }
            res = timeout(delivery_timeout, stream.write_chunk(batch.freeze())) => res,
        };
        match write_res {
            Ok(Ok(())) => {}
            Ok(Err(_)) => {
                stream.reset(0);
                return;
            }
            Err(_) => {
                stream.reset(RESET_DELIVERY_TIMEOUT);
                return;
            }
        }
        if let Some(payload) = separate_payload {
            let write_res = tokio::select! {
                biased;
                code = recv_oneshot(&mut reset) => {
                    stream.reset(code);
                    return;
                }
                _ = cancel.wait_for(|cancelled| *cancelled) => {
                    stream.reset(0);
                    return;
                }
                res = timeout(delivery_timeout, stream.write_chunk(payload)) => res,
            };
            match write_res {
                Ok(Ok(())) => {}
                Ok(Err(_)) => {
                    stream.reset(0);
                    return;
                }
                Err(_) => {
                    stream.reset(RESET_DELIVERY_TIMEOUT);
                    return;
                }
            }
        }
    }
}

async fn accept_unis<S: Session>(
    session: S,
    unis: mpsc::UnboundedSender<UniEvent<S::RecvStream>>,
) -> Stop {
    let mut header_tasks: JoinSet<()> = JoinSet::new();
    loop {
        while header_tasks.try_join_next().is_some() {}
        let stream = match session.accept_uni().await {
            Ok(stream) => stream,
            Err(error) => return transport_stop(error),
        };
        let unis = unis.clone();
        header_tasks.spawn(async move {
            let mut reader = Reader::new(stream);
            match header(&mut reader).await {
                Ok(hdr) => {
                    let _ = unis.send(UniEvent::Header(hdr, reader));
                }
                Err(ReadError::Malformed | ReadError::Finished) => {
                    let _ = unis.send(UniEvent::MalformedHeader);
                }
                Err(ReadError::Transport(error)) => {
                    if error.stream_error().is_some() {
                        let _ = unis.send(UniEvent::MalformedHeader);
                    } else {
                        let _ = unis.send(UniEvent::TransportLost);
                    }
                }
            }
        });
    }
}

async fn read_control_stream<R: web_transport_trait::RecvStream>(
    mut reader: Reader<R>,
    extensions: bool,
    cap: u64,
    deliver: mpsc::Sender<Incoming>,
) -> Stop {
    loop {
        match next_object(&mut reader, extensions, cap).await {
            Ok(Some(frame)) => {
                if deliver.send(Incoming::Frame(frame)).await.is_err() {
                    return Stop::Consumer;
                }
            }
            Ok(None) => return Stop::Failed,
            Err(ObjectError::Malformed) => return Stop::Failed,
            Err(ObjectError::Oversized(length)) => return Stop::Oversized(length),
            Err(ObjectError::StreamReset(_)) => return Stop::Failed,
            Err(ObjectError::TransportLost) => return Stop::Transport,
        }
    }
}

async fn read_dynamic_subgroup<R: web_transport_trait::RecvStream>(
    mut reader: Reader<R>,
    subgroup: u64,
    extensions: bool,
    cap: u64,
    deliver: mpsc::Sender<TrackEvent>,
    activity: Arc<AtomicU64>,
) -> SubgroupOutcome {
    loop {
        match next_object(&mut reader, extensions, cap).await {
            Ok(Some(payload)) => {
                activity.fetch_add(1, Ordering::Release);
                if deliver
                    .send(TrackEvent::Frame { subgroup, payload })
                    .await
                    .is_err()
                {
                    return SubgroupOutcome::Ended;
                }
                activity.fetch_add(1, Ordering::Release);
            }
            Ok(None) => {
                drop(reader);
                if subgroup >= 1 {
                    let _ = deliver.send(TrackEvent::SubgroupEnded { subgroup }).await;
                }
                return SubgroupOutcome::Ended;
            }
            Err(ObjectError::StreamReset(code)) => {
                drop(reader);
                let _ = deliver
                    .send(TrackEvent::SubgroupReset { subgroup, code })
                    .await;
                return SubgroupOutcome::Reset;
            }
            Err(ObjectError::Oversized(length)) => {
                drop(reader);
                let _ = deliver
                    .send(TrackEvent::Oversized { subgroup, length })
                    .await;
                return SubgroupOutcome::Oversized;
            }
            Err(ObjectError::Malformed) => {
                drop(reader);
                return SubgroupOutcome::Failed;
            }
            Err(ObjectError::TransportLost) => {
                drop(reader);
                return SubgroupOutcome::Ended;
            }
        }
    }
}

async fn header<R: web_transport_trait::RecvStream>(
    reader: &mut Reader<R>,
) -> Result<SubgroupHeader, ReadError<R::Error>> {
    let kind = reader.varint().await?;
    let (priority, flags) = match kind {
        0x10..=0x1d => (true, kind - 0x10),
        0x30..=0x3d => (false, kind - 0x30),
        _ => return Err(ReadError::Malformed),
    };
    if flags & 0x06 == 0x06 {
        return Err(ReadError::Malformed);
    }
    let alias = reader.varint().await?;
    if reader.varint().await? != 0 {
        return Err(ReadError::Malformed);
    }
    let subgroup = if flags & 0x04 != 0 {
        reader.varint().await?
    } else {
        0
    };
    if priority {
        reader.byte().await?;
    }
    Ok(SubgroupHeader {
        alias,
        subgroup,
        extensions: flags & 0x01 != 0,
    })
}

enum ObjectError {
    Malformed,
    Oversized(u64),
    StreamReset(u32),
    TransportLost,
}

fn object_read_error<E: web_transport_trait::Error>(error: ReadError<E>) -> ObjectError {
    match error {
        ReadError::Malformed | ReadError::Finished => ObjectError::Malformed,
        ReadError::Transport(error) => match error.stream_error() {
            Some(code) => ObjectError::StreamReset(code),
            None => ObjectError::TransportLost,
        },
    }
}

async fn next_object<R: web_transport_trait::RecvStream>(
    reader: &mut Reader<R>,
    extensions: bool,
    cap: u64,
) -> Result<Option<Bytes>, ObjectError> {
    let Some(delta) = reader.varint_or_eof().await.map_err(object_read_error)? else {
        return Ok(None);
    };
    if delta != 0 {
        return Err(ObjectError::Malformed);
    }
    if extensions {
        let length = reader.varint().await.map_err(object_read_error)?;
        if length > wire::EXTENSION_BYTES {
            return Err(ObjectError::Malformed);
        }
        reader.skip(length).await.map_err(object_read_error)?;
    }
    let length = reader.varint().await.map_err(object_read_error)?;
    if length == 0 {
        return Err(ObjectError::Malformed);
    }
    if length > cap {
        return Err(ObjectError::Oversized(length));
    }
    reader
        .exact(usize::try_from(length).map_err(|_| ObjectError::Oversized(length))?)
        .await
        .map(Some)
        .map_err(object_read_error)
}

async fn accept_namespaces<S: Session>(
    session: S,
    peer_requests: Arc<PeerRequests>,
    allow_tracks: bool,
) -> Stop {
    let mut held = Vec::new();
    loop {
        let (mut send, receive) = match session.accept_bi().await {
            Ok(streams) => streams,
            Err(error) => return transport_stop(error),
        };
        let mut reader = Reader::new(receive);
        let (kind, body) = match reader.message().await {
            Ok(message) => message,
            Err(ReadError::Transport(error)) if error.stream_error().is_some() => continue,
            Err(error) => return read_stop(error),
        };
        let Ok((reply, matched)) =
            subscribe_namespace_reply(kind, Body(body), &peer_requests, allow_tracks)
        else {
            return Stop::Failed;
        };
        if let Err(error) = send.write_all(&reply).await {
            if error.stream_error().is_some() {
                continue;
            }
            return transport_stop(error);
        }
        if matched {
            if held.len() >= wire::REQUEST_LIMIT as usize {
                held.remove(0);
            }
            held.push((send, reader.into_inner()));
        } else {
            let _ = send.finish();
        }
    }
}

fn subscribe_namespace_reply(
    kind: u64,
    mut body: Body,
    peer_requests: &PeerRequests,
    allow_tracks: bool,
) -> Result<(Bytes, bool), Malformed> {
    if kind != wire::SUBSCRIBE_NAMESPACE {
        return Err(Malformed);
    }
    let id = body.varint()?;
    peer_requests.accept(id)?;
    let prefix = body.namespace()?;
    body.varint()?;
    body.params()?;
    body.end()?;
    let suffixes = wire::matching_namespaces(&prefix, allow_tracks);
    if suffixes.is_empty() {
        return Ok((
            wire::request_error(id, wire::DOES_NOT_EXIST, "does not exist"),
            false,
        ));
    }
    let mut reply = BytesMut::new();
    reply.extend_from_slice(&wire::request_ok(id));
    for suffix in suffixes {
        reply.extend_from_slice(&wire::advertised(suffix));
    }
    Ok((reply.freeze(), true))
}

fn transport_stop<E: web_transport_trait::Error>(error: E) -> Stop {
    if error.stream_error().is_some() {
        Stop::Failed
    } else {
        Stop::Transport
    }
}

fn read_stop<E: web_transport_trait::Error>(error: ReadError<E>) -> Stop {
    match error {
        ReadError::Malformed | ReadError::Finished => Stop::Failed,
        ReadError::Transport(error) => transport_stop(error),
    }
}

pub(crate) fn transport_error<E: web_transport_trait::Error>(error: E) -> Error {
    match error.session_error() {
        Some((code, _)) => Error::Closed(
            code.checked_sub(64)
                .and_then(|code| u16::try_from(code).ok()),
        ),
        None => Error::Transport(error.to_string()),
    }
}

fn read_error<E: web_transport_trait::Error>(error: ReadError<E>) -> Error {
    match error {
        ReadError::Malformed | ReadError::Finished => Error::Protocol,
        ReadError::Transport(error) => transport_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt;

    #[derive(Clone, Debug)]
    enum FakeError {
        StreamReset(u32),
    }

    impl fmt::Display for FakeError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::StreamReset(code) => write!(f, "stream reset {code}"),
            }
        }
    }

    impl std::error::Error for FakeError {}

    impl web_transport_trait::Error for FakeError {
        fn session_error(&self) -> Option<(u32, String)> {
            None
        }

        fn stream_error(&self) -> Option<u32> {
            match self {
                Self::StreamReset(code) => Some(*code),
            }
        }
    }

    struct ResetRecvStream {
        reset_code: u32,
    }

    impl web_transport_trait::RecvStream for ResetRecvStream {
        type Error = FakeError;

        fn stop(&mut self, _code: u32) {}

        async fn read(&mut self, _dst: &mut [u8]) -> Result<Option<usize>, Self::Error> {
            Err(FakeError::StreamReset(self.reset_code))
        }

        async fn read_chunk(&mut self, _max: usize) -> Result<Option<Bytes>, Self::Error> {
            Err(FakeError::StreamReset(self.reset_code))
        }

        async fn closed(&mut self) -> Result<(), Self::Error> {
            Err(FakeError::StreamReset(self.reset_code))
        }
    }

    struct StalledSendStream {
        reset_tx: Option<oneshot::Sender<u32>>,
        fail_writes: bool,
    }

    impl web_transport_trait::SendStream for StalledSendStream {
        type Error = FakeError;

        fn set_priority(&mut self, _order: u8) {}

        fn finish(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }

        fn reset(&mut self, code: u32) {
            if let Some(tx) = self.reset_tx.take() {
                let _ = tx.send(code);
            }
        }

        async fn write(&mut self, _buf: &[u8]) -> Result<usize, Self::Error> {
            if self.fail_writes {
                pending().await
            } else {
                Ok(_buf.len())
            }
        }

        async fn write_chunk(&mut self, _buf: Bytes) -> Result<(), Self::Error> {
            pending().await
        }

        async fn closed(&mut self) -> Result<(), Self::Error> {
            pending().await
        }
    }

    #[derive(Clone)]
    struct StalledSession {
        reset_tx: Arc<Mutex<Option<oneshot::Sender<u32>>>>,
    }

    impl web_transport_trait::Session for StalledSession {
        type SendStream = StalledSendStream;
        type RecvStream = ResetRecvStream;
        type Error = FakeError;

        async fn accept_uni(&self) -> Result<Self::RecvStream, Self::Error> {
            pending().await
        }

        async fn accept_bi(&self) -> Result<(Self::SendStream, Self::RecvStream), Self::Error> {
            pending().await
        }

        async fn open_bi(&self) -> Result<(Self::SendStream, Self::RecvStream), Self::Error> {
            pending().await
        }

        async fn open_uni(&self) -> Result<Self::SendStream, Self::Error> {
            let reset_tx = self.reset_tx.lock().unwrap().take();
            Ok(StalledSendStream {
                reset_tx,
                fail_writes: true,
            })
        }

        fn close(&self, _code: u32, _reason: &str) {}

        async fn closed(&self) -> Self::Error {
            pending().await
        }

        fn send_datagram(&self, _payload: Bytes) -> Result<(), Self::Error> {
            Ok(())
        }

        async fn recv_datagram(&self) -> Result<Bytes, Self::Error> {
            pending().await
        }

        fn max_datagram_size(&self) -> usize {
            0
        }
    }

    #[tokio::test]
    async fn subgroup_zero_stream_reset_emits_track_event() {
        let reader = Reader::new(ResetRecvStream { reset_code: 0x42 });
        let (deliver_tx, mut deliver_rx) = mpsc::channel(4);
        let activity = Arc::new(AtomicU64::new(0));

        let outcome = read_dynamic_subgroup(reader, 0, false, 1024, deliver_tx, activity).await;
        assert!(matches!(outcome, SubgroupOutcome::Reset));
        assert_eq!(
            deliver_rx.recv().await,
            Some(TrackEvent::SubgroupReset {
                subgroup: 0,
                code: 0x42,
            })
        );
    }

    #[tokio::test]
    async fn stalled_subgroup_publisher_resets_stream_on_delivery_timeout() {
        assert_eq!(DELIVERY_TIMEOUT, Duration::from_secs(30));

        let (reset_tx, reset_rx) = oneshot::channel();
        let session = StalledSession {
            reset_tx: Arc::new(Mutex::new(Some(reset_tx))),
        };
        let (cmds_tx, cmds_rx) = mpsc::channel(4);
        let (_sub_reset_tx, sub_reset_rx) = oneshot::channel();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let (_drain_tx, drain_rx) = watch::channel(false);
        let stream_count = Arc::new(AtomicU64::new(0));

        let task = tokio::spawn(run_subgroup_publisher_with_timeout(
            session,
            1,
            1,
            2,
            cmds_rx,
            sub_reset_rx,
            cancel_rx,
            drain_rx,
            stream_count.clone(),
            Duration::from_millis(40),
        ));
        cmds_tx.try_send(Bytes::from_static(b"delta")).unwrap();

        let code = timeout(Duration::from_secs(2), reset_rx)
            .await
            .expect("stalled write must time out and reset stream")
            .unwrap();
        assert_eq!(code, RESET_DELIVERY_TIMEOUT);
        task.await.unwrap();
        assert_eq!(stream_count.load(Ordering::Acquire), 1);
    }
}
