#![allow(dead_code)]

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use compio::net::TcpListener;
use cyper_axum::ws::WebSocketUpgrade;
use futures_channel::oneshot;
use futures_util::FutureExt;
use prost::Message;
use see::sync as watch;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_core::exec::{TaskHandle, interval, spawn_local, timeout};
use ycoding_protocol::{
    OPERATIONS,
    connection::{Budgets, Config, Connection, Decision},
    decode_strict, v5,
};

pub const WAIT: Duration = Duration::from_secs(10);

pub enum Command {
    Request(v5::Request, oneshot::Sender<String>),
    Cancel(String, oneshot::Sender<u64>),
    Close(u16),
    Probe(oneshot::Sender<(Instant, u64)>),
    Raw(v5::Frame),
    Body(v5::frame::Body),
    ConsumeEvent(u64),
}

pub struct Opening {
    pub generation: usize,
    pub commands: async_channel::Sender<Command>,
}

pub struct Seen {
    pub generation: usize,
    pub frame: Option<v5::Frame>,
}

#[derive(Clone, Copy)]
pub enum FirstConnection {
    Normal,
    CloseBeforeReady(u16),
    RefuseUpgrade,
    Gone,
    WithholdInventoryCredit,
    WithholdReady,
}

struct Shared {
    frames: async_channel::Sender<Seen>,
    openings: async_channel::Sender<Opening>,
    generation: AtomicUsize,
    unavailable: std::sync::atomic::AtomicBool,
    upgrades: watch::Sender<usize>,
    bulk_credits: AtomicUsize,
    tasks: Mutex<Vec<TaskHandle<()>>>,
    ready_revision: u32,
    corrupt_digest: bool,
    budgets: Budgets,
    first: FirstConnection,
}

pub struct Relay {
    pub address: SocketAddr,
    pub frames: async_channel::Receiver<Seen>,
    pub openings: async_channel::Receiver<Opening>,
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
    server: TaskHandle<()>,
}

impl Relay {
    pub async fn start(revision: u32, corrupt_digest: bool, budgets: Budgets) -> Self {
        Self::spawn(revision, corrupt_digest, budgets, FirstConnection::Normal).await
    }

    pub async fn spawn(
        revision: u32,
        corrupt_digest: bool,
        budgets: Budgets,
        first: FirstConnection,
    ) -> Self {
        let (frames, receiver) = async_channel::bounded(512);
        let (openings, opened) = async_channel::bounded(16);
        let shared = Arc::new(Shared {
            frames,
            openings,
            generation: AtomicUsize::new(0),
            unavailable: Default::default(),
            upgrades: watch::channel(0).0,
            bulk_credits: AtomicUsize::new(0),
            tasks: Mutex::new(Vec::new()),
            ready_revision: revision,
            corrupt_digest,
            budgets,
            first,
        });
        let router = Router::new()
            .route(ycoding_moq::AGENT_PATH, get(upgrade))
            .with_state(shared.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = watch::channel(false);
        let server = spawn_local(async move {
            cyper_axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = stopped.changed().await;
                })
                .await
                .unwrap();
        });
        Self {
            address,
            frames: receiver,
            openings: opened,
            shared,
            stop,
            server,
        }
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn interrupt(&self, unavailable: bool) {
        self.shared
            .unavailable
            .store(unavailable, Ordering::Release);
    }

    pub fn upgrades(&self) -> usize {
        *self.shared.upgrades.borrow()
    }

    pub async fn wait_upgrades(&self, count: usize) {
        let mut attempts = self.shared.upgrades.subscribe();
        timeout(WAIT, attempts.wait_for(|n| *n >= count))
            .await
            .unwrap()
            .unwrap();
    }

    pub fn bulk_credits(&self) -> usize {
        self.shared.bulk_credits.load(Ordering::Acquire)
    }

    pub async fn opening(&mut self) -> Opening {
        timeout(WAIT, self.openings.recv()).await.unwrap().unwrap()
    }

    pub async fn matching(
        &mut self,
        generation: usize,
        predicate: impl Fn(&v5::Frame) -> bool,
    ) -> v5::Frame {
        timeout(WAIT, async {
            loop {
                let seen = self.frames.recv().await.unwrap();
                if seen.generation != generation {
                    continue;
                }
                let frame = seen
                    .frame
                    .expect("relay connection closed before expected frame");
                if predicate(&frame) {
                    return frame;
                }
            }
        })
        .await
        .unwrap()
    }

    pub async fn closed(&mut self, generation: usize) {
        timeout(WAIT, async {
            loop {
                let seen = self.frames.recv().await.unwrap();
                if seen.generation == generation && seen.frame.is_none() {
                    return;
                }
            }
        })
        .await
        .unwrap();
    }

    pub async fn shutdown(self) {
        let _ = self.stop.send_replace(true);
        timeout(WAIT, self.server).await.unwrap().unwrap();
        let tasks = std::mem::take(&mut *self.shared.tasks.lock().unwrap());
        for task in tasks {
            timeout(WAIT, task).await.unwrap().unwrap();
        }
    }
}

impl Opening {
    pub async fn request(&self, operation_id: u32, scope: v5::Scope, payload: Vec<u8>) -> String {
        let (send, receive) = oneshot::channel();
        self.commands
            .send(Command::Request(
                v5::Request {
                    request_id: String::new(),
                    operation_id,
                    scope,
                    payload,
                },
                send,
            ))
            .await
            .unwrap();
        timeout(WAIT, receive).await.unwrap().unwrap()
    }

    pub async fn cancel(&self, id: String) -> u64 {
        let (send, receive) = oneshot::channel();
        self.commands.send(Command::Cancel(id, send)).await.unwrap();
        timeout(WAIT, receive).await.unwrap().unwrap()
    }
}

async fn upgrade(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let unavailable = shared.unavailable.load(Ordering::Acquire);
    let mut attempt = 0;
    shared.upgrades.send_modify(|n| {
        attempt = *n;
        *n += 1;
    });
    if headers
        .get("Authorization")
        .and_then(|header| header.to_str().ok())
        != Some("Bearer stand-in-token")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if attempt == 0 && matches!(shared.first, FirstConnection::Gone) {
        return StatusCode::GONE.into_response();
    }
    if unavailable || (attempt == 0 && matches!(shared.first, FirstConnection::RefuseUpgrade)) {
        return (StatusCode::SERVICE_UNAVAILABLE, "fixture upgrade body").into_response();
    }
    if !ycoding_moq::offers_subprotocol(&headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    upgrade
        .protocols([ycoding_moq::SUBPROTOCOL])
        .on_upgrade(move |socket| async move {
            let Ok(carrier) = ycoding_moq::accept_websocket_with_options(
                socket,
                ycoding_moq::Options::legacy(ycoding_protocol::limits::CLIENT_FRAME_BYTES),
            )
            .await
            else {
                return;
            };
            let task = ycoding_core::exec::spawn_local(drive(carrier, shared.clone()));
            shared.tasks.lock().unwrap().push(task);
        })
}

fn reserve(epoch: &str, body: v5::frame::Body) -> u64 {
    v5::Frame {
        revision: 5,
        connection_epoch: Some(epoch.into()),
        ledger: Some(v5::LedgerClass::Normal as i32),
        delivery_ordinal: Some(u64::MAX),
        tiny_consumed_through: Some(u64::MAX),
        body: Some(body),
    }
    .encoded_len() as u64
}

async fn drive(mut socket: ycoding_moq::Carrier, shared: Arc<Shared>) {
    let generation = shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
    let epoch = format!("relay-connection-{generation}");
    let mut machine = Connection::new(
        Config {
            local_role: v5::PeerRole::Relay,
            peer_role: v5::PeerRole::Agent,
            source_epoch: "relay-source".into(),
            connection_epoch: epoch.clone(),
            budgets: shared.budgets.clone(),
            authorized_sessions: BTreeSet::new(),
            authorized_workspaces: BTreeSet::new(),
            reservation: None,
            event_types: BTreeSet::from([
                "ycoding.v5.SessionLogItem".into(),
                "ycoding.v5.PublicEvent".into(),
                "ycoding.v5.IndexNotice".into(),
            ]),
            tracks: false,
        },
        OPERATIONS.clone(),
        0,
    )
    .unwrap();
    let (commands, command) = async_channel::bounded(32);
    shared
        .openings
        .send(Opening {
            generation,
            commands,
        })
        .await
        .unwrap();
    let started = Instant::now();
    let mut ticker = interval(Duration::from_millis(5));
    let mut requests = BTreeMap::new();
    let mut scopes = BTreeMap::new();
    let mut epochs: BTreeMap<String, String> = BTreeMap::new();
    let mut cancels = BTreeMap::new();
    let mut probe: Option<oneshot::Sender<(Instant, u64)>> = None;
    loop {
        let now = started.elapsed().as_millis() as u64;
        while let Some(prepared) = machine.prepare_handoff(now) {
            let mut frame = prepared.frame().clone();
            if let Some(v5::frame::Body::Ready(ready)) = &mut frame.body {
                ready.revision = shared.ready_revision;
                if shared.corrupt_digest {
                    ready.contract_digest[0] ^= 1;
                }
            }
            let bytes = frame.encode_to_vec();
            if !socket.send(bytes.clone()) {
                break;
            }
            if let Some(v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::Ping(ping)),
            })) = &frame.body
                && let Some(reply) = probe.take()
            {
                let _ = reply.send((Instant::now(), ping.id));
            }
            if matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Credit(credit)) })) if credit.ledger == v5::LedgerClass::Bulk as i32)
            {
                shared.bulk_credits.fetch_add(1, Ordering::Release);
            }
            let _ = machine.handoff(prepared, bytes.len() as u64, now).unwrap();
            if let Some(v5::frame::Body::Request(request)) = &frame.body
                && let Some(reply) = requests.remove(&request.request_id)
            {
                let _ = oneshot::Sender::<String>::send(reply, request.request_id.clone());
            }
            if let Some(v5::frame::Body::Control(v5::Control {
                kind:
                    Some(v5::control::Kind::Cancel(v5::Cancel {
                        target: Some(v5::cancel::Target::RequestId(id)),
                    })),
            })) = &frame.body
                && let Some(reply) = cancels.remove(id)
            {
                let _ = oneshot::Sender::<u64>::send(reply, frame.delivery_ordinal.unwrap());
            }
        }
        if let Some(close) = machine
            .take_decisions()
            .into_iter()
            .find(|decision| matches!(decision, Decision::Closed(_)))
        {
            eprintln!("relay connection {generation} ended: {close:?}");
            break;
        }
        futures_util::select! {
            _ = ticker.tick().fuse() => {},
            next = command.recv().fuse() => match next {
                Ok(Command::Request(request, reply)) => {
                    let scope = request.scope.clone();
                    let reserved = reserve(&epoch, v5::frame::Body::Request(v5::Request { request_id: u64::MAX.to_string(), ..request.clone() }));
                    let id = machine.request(request.operation_id, request.scope, request.payload, reserved, started.elapsed().as_millis() as u64).unwrap();
                    scopes.insert(id.clone(), scope);
                    requests.insert(id, reply);
                },
                Ok(Command::Cancel(id, reply)) => {
                    let _ = machine.cancel_request(&id, started.elapsed().as_millis() as u64).unwrap();
                    cancels.insert(id, reply);
                },
                Ok(Command::Probe(reply)) => {
                    assert!(probe.replace(reply).is_none());
                    machine.probe().unwrap();
                }
                Ok(Command::Close(code)) => {
                    socket.close(code, "stand-in close").await;
                    return shared.frames.send(Seen { generation, frame: None }).await.unwrap_or(());
                },
                Ok(Command::Raw(frame)) => { assert!(socket.send(frame.encode_to_vec())); },
                Ok(Command::Body(body)) => {
                    let reserved = reserve(&epoch, body.clone());
                    machine.enqueue(body, reserved, started.elapsed().as_millis() as u64).unwrap();
                },
                Ok(Command::ConsumeEvent(ordinal)) => {
                    machine.consume(v5::LedgerClass::Event, ordinal, started.elapsed().as_millis() as u64).unwrap();
                },
                Err(_) => break,
            },
            next = socket.recv().fuse() => {
                let bytes = match next { ycoding_moq::Incoming::Frame(bytes) => bytes, end => { eprintln!("relay connection {generation} ended: {end:?}"); break } };
                let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
                shared.frames.send(Seen { generation, frame: Some(frame.clone()) }).await.unwrap();
                if generation == 1
                    && let FirstConnection::CloseBeforeReady(code) = shared.first
                    && matches!(frame.body, Some(v5::frame::Body::Hello(_)))
                {
                    socket.close(code, "stand-in close").await;
                    return shared.frames.send(Seen { generation, frame: None }).await.unwrap_or(());
                }
                if generation == 1 && matches!(shared.first, FirstConnection::WithholdReady) {
                    continue;
                }
                let Some(token) = machine.admit_incoming(bytes.len() as u64) else {
                    eprintln!("relay connection {generation} ended: incoming budget refused {} bytes", bytes.len());
                    break;
                };
                let ordinal = frame.delivery_ordinal;
                let ledger = frame.ledger;
                let decisions = machine.accept_incoming(&token, frame, started.elapsed().as_millis() as u64).unwrap();
                let mut closed = false;
                for decision in decisions {
                    match decision {
                        Decision::Forward(frame) => {
                            if let Some(v5::frame::Body::Result(result)) = &frame.body
                                && matches!(result.operation_id, 4000 | 4039)
                                && let Some(v5::result::Outcome::Success(payload)) = &result.outcome {
                                let subscription_id = if result.operation_id == 4039 { decode_strict::<v5::SessionLogResult>(&payload.payload).unwrap().subscription_id } else { decode_strict::<v5::EventSubscribeResult>(&payload.payload).unwrap().subscription_id };
                                let id = String::from_utf16(&ycoding_protocol::decode_lossless(&subscription_id, 1024).unwrap()).unwrap();
                                let scope = scopes.get(&result.request_id).unwrap().clone();
                                let session = match &scope.target { Some(v5::scope::Target::Session(id)) => id, _ => panic!("Session subscription") };
                                machine.accept_subscription(&result.request_id, id, scope.clone(), started.elapsed().as_millis() as u64, ycoding_protocol::connection::Direction::Receive, Some(epochs.get(session).unwrap().clone())).unwrap();
                            }
                            if ledger != Some(v5::LedgerClass::Event as i32) {
                                machine.consume(v5::LedgerClass::try_from(ledger.unwrap()).unwrap(), ordinal.unwrap(), started.elapsed().as_millis() as u64).unwrap();
                            }
                        },
                        Decision::Resync(resync) => {
                            if let Some(v5::scope::Target::Session(id)) = resync.scope.target { epochs.insert(id, resync.source_epoch); }
                            assert_eq!(ledger, Some(v5::LedgerClass::Normal as i32), "Unexpected event epoch invalidation");
                        },
                        Decision::Control(control) => {
                            if generation == 1
                                && matches!(shared.first, FirstConnection::WithholdInventoryCredit)
                                && matches!(control.kind, Some(v5::control::Kind::InventoryInvalidated(_)))
                            {
                                continue;
                            }
                            machine.consume(v5::LedgerClass::try_from(ledger.unwrap()).unwrap(), ordinal.unwrap(), started.elapsed().as_millis() as u64).unwrap();
                        },
                        Decision::Closed(close) => {
                            eprintln!("relay connection {generation} ended: {close:?}");
                            closed = true;
                        }
                        _ => {},
                    }
                }
                if closed { break; }
            }
        }
    }
    let _ = shared
        .frames
        .send(Seen {
            generation,
            frame: None,
        })
        .await;
}
