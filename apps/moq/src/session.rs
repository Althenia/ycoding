use crate::{
    Carrier, Error, Incoming, Side,
    wire::{self, Body, Malformed, ReadError, Reader},
};
use bytes::{Bytes, BytesMut};
use futures_util::FutureExt;
use std::{future::pending, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{sleep, timeout},
};
use web_transport_trait::{SendStream as _, Session};

const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_secs(1);
const DRAIN: Duration = Duration::from_millis(250);
const GRACE: Duration = Duration::from_millis(250);
const FLUSH: Duration = Duration::from_secs(1);
const FLUSH_GRACE: Duration = Duration::from_millis(25);
const ALIAS: u64 = 0;
const WRITE_BYTES: usize = 16 * 1024;
const WRITE_OBJECTS: usize = 16;

pub(crate) type OnClose = Box<dyn FnOnce(u16) + Send>;

pub(crate) struct Control<S: Session> {
    send: S::SendStream,
    reader: Reader<S::RecvStream>,
    peer_max: u64,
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
    cap: u64,
    on_close: Option<OnClose>,
) -> Result<Carrier, Error> {
    control
        .send
        .write_all(&wire::server_setup())
        .await
        .map_err(transport_error)?;
    Ok(spawn(
        session,
        Side::Responder,
        control,
        cap,
        on_close,
        None,
    ))
}

pub(crate) async fn initiate<S: Session>(
    session: S,
    control: Control<S>,
    cap: u64,
    on_close: Option<OnClose>,
) -> Result<Carrier, Error> {
    let (ready, established) = oneshot::channel();
    let carrier = spawn(
        session,
        Side::Initiator,
        control,
        cap,
        on_close,
        Some(ready),
    );
    match established.await {
        Ok(None) => Ok(carrier),
        Ok(Some(Incoming::Closed { code, .. })) => Err(Error::Closed(code)),
        Ok(Some(_)) => Err(Error::Protocol),
        Err(_) => Err(Error::Closed(None)),
    }
}

pub(crate) fn reject<S: Session>(session: &S, code: u16, reason: &str) {
    session.close(u32::from(code) + 64, reason);
}

fn spawn<S: Session>(
    session: S,
    side: Side,
    control: Control<S>,
    cap: u64,
    on_close: Option<OnClose>,
    ready: Option<oneshot::Sender<Option<Incoming>>>,
) -> Carrier {
    let (outgoing, queued) = mpsc::unbounded_channel();
    let (deliver, incoming) = mpsc::channel(2);
    let (close, requested) = oneshot::channel();
    let task = tokio::spawn(drive(Drive {
        session,
        side,
        control,
        cap,
        on_close,
        ready,
        queued,
        deliver,
        requested,
    }));
    Carrier {
        outgoing: Some(outgoing),
        incoming,
        close: Some(close),
        task: Some(task),
    }
}

struct Drive<S: Session> {
    session: S,
    side: Side,
    control: Control<S>,
    cap: u64,
    on_close: Option<OnClose>,
    ready: Option<oneshot::Sender<Option<Incoming>>>,
    queued: mpsc::UnboundedReceiver<Bytes>,
    deliver: mpsc::Sender<Incoming>,
    requested: oneshot::Receiver<(u16, String, oneshot::Sender<()>)>,
}

enum Stop {
    Failed,
    Oversized(u64),
    Transport,
    Closed(Incoming),
    Consumer,
}

async fn drive<S: Session>(drive: Drive<S>) {
    let Drive {
        session,
        side,
        control,
        cap,
        on_close,
        ready,
        mut queued,
        deliver,
        mut requested,
    } = drive;
    let (subscribed, subscription) = oneshot::channel();
    let (aliased, alias) = oneshot::channel();
    let (closing, closed) = watch::channel(false);
    let (drained, flushed) = oneshot::channel();
    let (writes, pending_writes) = mpsc::unbounded_channel();
    let request = match side {
        Side::Initiator => 0,
        Side::Responder => 1,
    };
    let _ = writes.send(wire::subscribe(request, side.peer_track()));
    let mut state = State {
        side,
        request,
        peer_max: control.peer_max,
        writes: writes.clone(),
        subscribed: Some(subscribed),
        aliased: Some(aliased),
        peer_subscription: None,
        accepted: false,
        ready,
    };
    let Control { send, reader, .. } = control;
    let mut control_loop = Box::pin(state.run(reader).fuse());
    let mut writer = Box::pin(write_control(send, pending_writes).fuse());
    let mut publish =
        Box::pin(publish(session.clone(), subscription, &mut queued, closed, drained).fuse());
    let mut receive = Box::pin(receive(session.clone(), alias, cap, deliver.clone()).fuse());
    let mut namespaces = Box::pin(namespaces(session.clone()).fuse());
    let mut flushed = flushed;
    let (stop, receive_done) = tokio::select! {
        stop = &mut control_loop => (stop, false),
        stop = &mut writer => (stop, false),
        stop = &mut publish => (stop, false),
        stop = &mut receive => (stop, true),
        stop = &mut namespaces => (stop, false),
        error = session.closed() => (Stop::Closed(closed_with(&error)), false),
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
            if !receive_done {
                let _ = timeout(DRAIN, &mut receive).await;
            }
            terminal
        }
        Err(terminal) => terminal,
    };
    drop(control_loop);
    match state.ready.take() {
        Some(ready) => {
            let _ = ready.send(Some(terminal));
        }
        None => {
            let _ = deliver.send(terminal).await;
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

struct State {
    side: Side,
    request: u64,
    peer_max: u64,
    writes: mpsc::UnboundedSender<Bytes>,
    subscribed: Option<oneshot::Sender<()>>,
    aliased: Option<oneshot::Sender<u64>>,
    peer_subscription: Option<u64>,
    accepted: bool,
    ready: Option<oneshot::Sender<Option<Incoming>>>,
}

impl State {
    async fn run<R: web_transport_trait::RecvStream>(&mut self, mut reader: Reader<R>) -> Stop {
        if self.peer_max <= self.request {
            return Stop::Failed;
        }
        loop {
            let (kind, body) = match reader.message().await {
                Ok(message) => message,
                Err(error) => return read_stop(error),
            };
            if self.handle(kind, Body(body)).is_err() {
                return Stop::Failed;
            }
        }
    }

    fn handle(&mut self, kind: u64, mut body: Body) -> Result<(), Malformed> {
        match kind {
            wire::SUBSCRIBE => {
                let id = self.peer_request(&mut body)?;
                let namespace = body.namespace()?;
                let track = body.sized()?;
                let forward = body.params()?.into_iter().all(|(key, value)| {
                    key != wire::PARAM_FORWARD || !matches!(value, wire::Param::Int(0))
                });
                body.end()?;
                if !wire::is_namespace(&namespace) || track.as_ref() != self.side.track().as_bytes()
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
                let subscribed = self.subscribed.take().ok_or(Malformed)?;
                self.write(wire::subscribe_ok(id, ALIAS))?;
                let _ = subscribed.send(());
                self.peer_subscription = Some(id);
                self.check_ready();
            }
            wire::SUBSCRIBE_OK => {
                if body.varint()? != self.request {
                    return Err(Malformed);
                }
                let alias = body.varint()?;
                let aliased = self.aliased.take().ok_or(Malformed)?;
                let _ = aliased.send(alias);
                self.accepted = true;
                self.check_ready();
            }
            wire::REQUEST_ERROR | wire::PUBLISH_DONE => {
                if body.varint()? == self.request {
                    return Err(Malformed);
                }
            }
            wire::UNSUBSCRIBE => {
                if Some(body.varint()?) == self.peer_subscription {
                    return Err(Malformed);
                }
            }
            wire::PUBLISH_NAMESPACE => {
                let id = self.peer_request(&mut body)?;
                let namespace = body.namespace()?;
                body.params()?;
                body.end()?;
                if wire::is_namespace(&namespace) {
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
                let id = self.peer_request(&mut body)?;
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
            | wire::MAX_REQUEST_ID
            | wire::REQUESTS_BLOCKED
            | wire::FETCH_CANCEL
            | wire::UNSUBSCRIBE_NAMESPACE => {}
            _ => return Err(Malformed),
        }
        Ok(())
    }

    fn peer_request(&self, body: &mut Body) -> Result<u64, Malformed> {
        let id = body.varint()?;
        let parity = match self.side {
            Side::Initiator => 1,
            Side::Responder => 0,
        };
        if id % 2 != parity || id >= wire::REQUEST_LIMIT {
            return Err(Malformed);
        }
        Ok(id)
    }

    fn write(&self, message: Bytes) -> Result<(), Malformed> {
        self.writes.send(message).map_err(|_| Malformed)
    }

    fn check_ready(&mut self) {
        if self.accepted
            && self.peer_subscription.is_some()
            && let Some(ready) = self.ready.take()
        {
            let _ = ready.send(None);
        }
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

async fn publish<S: Session>(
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
    if let Err(error) = stream.write_all(&wire::subgroup_header(ALIAS)).await {
        return transport_stop(error);
    }
    while let Some(mut frame) = queued.recv().await {
        // Keep each object's wire header. Only combine writes that are already ready.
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

async fn receive<S: Session>(
    session: S,
    alias: oneshot::Receiver<u64>,
    cap: u64,
    deliver: mpsc::Sender<Incoming>,
) -> Stop {
    let stream = match session.accept_uni().await {
        Ok(stream) => stream,
        Err(error) => return transport_stop(error),
    };
    let mut reader = Reader::new(stream);
    let (announced, extensions) = match header(&mut reader).await {
        Ok(header) => header,
        Err(error) => return read_stop(error),
    };
    let Ok(alias) = alias.await else {
        return pending().await;
    };
    if announced != alias {
        return Stop::Failed;
    }
    loop {
        let object = tokio::select! {
            object = next_object(&mut reader, extensions, cap) => object,
            extra = session.accept_uni() => return match extra {
                Ok(_) => Stop::Failed,
                Err(error) => transport_stop(error),
            },
        };
        match object {
            Ok(frame) => {
                if deliver.send(Incoming::Frame(frame)).await.is_err() {
                    return Stop::Consumer;
                }
            }
            Err(stop) => return stop,
        }
    }
}

async fn header<R: web_transport_trait::RecvStream>(
    reader: &mut Reader<R>,
) -> Result<(u64, bool), ReadError<R::Error>> {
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
    if flags & 0x04 != 0 && reader.varint().await? != 0 {
        return Err(ReadError::Malformed);
    }
    if priority {
        reader.byte().await?;
    }
    Ok((alias, flags & 0x01 != 0))
}

async fn next_object<R: web_transport_trait::RecvStream>(
    reader: &mut Reader<R>,
    extensions: bool,
    cap: u64,
) -> Result<Bytes, Stop> {
    if reader.varint().await.map_err(read_stop)? != 0 {
        return Err(Stop::Failed);
    }
    if extensions {
        let length = reader.varint().await.map_err(read_stop)?;
        if length > wire::EXTENSION_BYTES {
            return Err(Stop::Failed);
        }
        reader.skip(length).await.map_err(read_stop)?;
    }
    let length = reader.varint().await.map_err(read_stop)?;
    if length == 0 {
        return Err(Stop::Failed);
    }
    if length > cap {
        return Err(Stop::Oversized(length));
    }
    reader
        .exact(usize::try_from(length).map_err(|_| Stop::Oversized(length))?)
        .await
        .map_err(read_stop)
}

async fn namespaces<S: Session>(session: S) -> Stop {
    let mut held = Vec::new();
    loop {
        let (mut send, receive) = match session.accept_bi().await {
            Ok(streams) => streams,
            Err(error) => return transport_stop(error),
        };
        let mut reader = Reader::new(receive);
        let (kind, body) = match reader.message().await {
            Ok(message) => message,
            Err(error) => return read_stop(error),
        };
        let Ok(reply) = subscribe_namespace(kind, Body(body)) else {
            return Stop::Failed;
        };
        if let Err(error) = send.write_all(&reply).await {
            return transport_stop(error);
        }
        if held.len() >= wire::REQUEST_LIMIT as usize {
            return Stop::Failed;
        }
        held.push((send, reader.into_inner()));
    }
}

fn subscribe_namespace(kind: u64, mut body: Body) -> Result<Bytes, Malformed> {
    if kind != wire::SUBSCRIBE_NAMESPACE {
        return Err(Malformed);
    }
    let id = body.varint()?;
    if id >= wire::REQUEST_LIMIT {
        return Err(Malformed);
    }
    let prefix = body.namespace()?;
    body.varint()?;
    body.params()?;
    body.end()?;
    if !wire::namespace_prefix(&prefix) {
        return Ok(wire::request_error(
            id,
            wire::DOES_NOT_EXIST,
            "does not exist",
        ));
    }
    let suffix = &wire::NAMESPACE_PARTS[prefix.len()..];
    Ok([wire::request_ok(id), wire::advertised(suffix)]
        .concat()
        .into())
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
