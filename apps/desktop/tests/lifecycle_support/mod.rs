use super::*;
use crate::backend::Spawned;
use crate::client::{ClientFuture, ManagedRegistration};
use crate::resources::{ResourceError, VerifiedRuntime};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use url::Url;
use ycoding_protocol::v5;

const VERSION: &str = "0.14.0";
const CHANNEL: &str = "desktop-tests";
const PID: u32 = 42;

fn health(pid: u32, source: &str) -> Health {
    Health {
        version: VERSION.into(),
        pid,
        source_epoch: source.into(),
    }
}

fn first(source: &str) -> ClientEvent {
    ClientEvent::Connected {
        source_epoch: source.into(),
        connection_epoch: "connection-epoch".into(),
    }
}

fn origin(port: u32) -> Url {
    Url::parse(&format!("http://127.0.0.1:{port}")).unwrap()
}

struct ProcessPlan {
    lost: Cancellation,
    retired: Arc<AtomicUsize>,
    retirement: Result<(), BackendError>,
    retirement_gate: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    ready: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
}

impl Default for ProcessPlan {
    fn default() -> Self {
        Self {
            lost: Cancellation::default(),
            retired: Arc::default(),
            retirement: Ok(()),
            retirement_gate: None,
            ready: None,
        }
    }
}

impl OwnedProcess for ProcessPlan {
    fn id(&self) -> u32 {
        PID
    }
    fn is_lost(&mut self) -> bool {
        self.lost.is_cancelled()
    }
    fn lost(&mut self) -> ClientFuture<'_, ()> {
        Box::pin(self.lost.cancelled())
    }
    fn retire(&mut self) -> ClientFuture<'_, Result<(), BackendError>> {
        Box::pin(async {
            self.retired.fetch_add(1, Ordering::SeqCst);
            if let Some((started, release)) = self.retirement_gate.take() {
                let _ = started.send(());
                release.await.map_err(|_| BackendError::Unconfirmed)?;
            }
            self.retirement
        })
    }
}

#[derive(Default)]
struct FakeBackend {
    plans: Mutex<VecDeque<ProcessPlan>>,
    launch_count: AtomicUsize,
    prepare_count: AtomicUsize,
    prepare_error: Mutex<Option<ResourceError>>,
}

impl Backend for FakeBackend {
    fn version(&self) -> &str {
        VERSION
    }
    fn prepare(&self) -> ClientFuture<'_, Result<VerifiedRuntime, BackendError>> {
        Box::pin(async {
            self.prepare_count.fetch_add(1, Ordering::SeqCst);
            if let Some(error) = self.prepare_error.lock().unwrap().take() {
                return Err(error.into());
            }
            Ok(VerifiedRuntime::fixture(VERSION, CHANNEL))
        })
    }
    fn spawn(&self, runtime: &VerifiedRuntime) -> Result<Spawned, BackendError> {
        assert_eq!(runtime.version(), VERSION);
        assert_eq!(runtime.channel(), CHANNEL);
        self.launch_count.fetch_add(1, Ordering::SeqCst);
        let mut plan = self.plans.lock().unwrap().pop_front().unwrap();
        let ready = plan.ready.take();
        Ok(Spawned {
            process: Box::new(plan),
            readiness: Box::pin(async {
                if let Some((waiting, ready)) = ready {
                    let _ = waiting.send(());
                    ready.await.map_err(|_| BackendError::Readiness)?;
                }
                Ok(Endpoint::Private {
                    origin: origin(49123),
                    password: "synthetic-own".into(),
                    pid: PID,
                    version: VERSION.into(),
                })
            }),
        })
    }
}

struct Script {
    event: Option<ClientEvent>,
    same_turn_loss: Option<Cancellation>,
    error: Option<ClientError>,
}

struct FakeClient {
    events: maitake_sync::Mutex<async_channel::Receiver<Script>>,
    closes: Arc<AtomicUsize>,
    close_gate: Mutex<Option<oneshot::Receiver<()>>>,
    close_error: Option<ClientError>,
}

impl FakeClient {
    fn new(close_error: Option<ClientError>) -> (Arc<Self>, async_channel::Sender<Script>) {
        let (send, recv) = async_channel::unbounded();
        (
            Arc::new(Self {
                events: maitake_sync::Mutex::new(recv),
                closes: Arc::default(),
                close_gate: Mutex::default(),
                close_error,
            }),
            send,
        )
    }
}

impl Client for FakeClient {
    fn read_attachment<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Cancellation,
    ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
        panic!("lifecycle must not read attachments")
    }
    fn request(
        &self,
        _request: v5::Request,
        _cancellation: Cancellation,
    ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
        panic!("lifecycle must not send workspace writes or reads")
    }

    fn next_event(
        &self,
        _cancellation: Cancellation,
    ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
        Box::pin(async {
            let Ok(script) = self.events.lock().await.recv().await else {
                return Ok(None);
            };
            if let Some(loss) = script.same_turn_loss {
                loss.cancel();
            }
            if let Some(error) = script.error {
                return Err(error);
            }
            Ok(script.event)
        })
    }

    fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
        Box::pin(async {
            self.closes.fetch_add(1, Ordering::SeqCst);
            let gate = self.close_gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.await.map_err(|_| ClientError::Close)?;
            }
            self.close_error.map_or(Ok(()), Err)
        })
    }
}

fn send_event(send: &async_channel::Sender<Script>, event: Option<ClientEvent>) {
    send.try_send(Script {
        event,
        same_turn_loss: None,
        error: None,
    })
    .unwrap_or_else(|_| panic!("event receiver closed"));
}

type AcquireGate = (oneshot::Sender<Cancellation>, oneshot::Receiver<()>);

#[derive(Default)]
struct FakeFactory {
    discovery: Mutex<VecDeque<Option<u32>>>,
    health: Mutex<VecDeque<(Health, &'static str)>>,
    acquisitions: Mutex<VecDeque<(Arc<FakeClient>, Option<AcquireGate>)>>,
    acquire_error: Mutex<Option<ClientError>>,
    acquire_errors: Mutex<VecDeque<ClientError>>,
    ensured: AtomicUsize,
}

impl ClientFactory for FakeFactory {
    fn acquire<'a>(
        &'a self,
        endpoint: &'a Endpoint,
        cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
        Box::pin(async {
            let (health, expected_auth) = self.health.lock().unwrap().pop_front().unwrap();
            match endpoint {
                Endpoint::Private {
                    password,
                    pid,
                    version,
                    ..
                } => {
                    assert_eq!(
                        (password.as_str(), *pid, version.as_str()),
                        (expected_auth, PID, VERSION)
                    );
                }
                Endpoint::Explicit { password, .. } => {
                    assert_eq!(
                        password.as_deref(),
                        (!expected_auth.is_empty()).then_some(expected_auth)
                    );
                }
                Endpoint::Managed { registration } => {
                    assert_eq!(expected_auth, "synthetic-registered");
                    assert_eq!(registration.parent(), Some(Path::new("/synthetic")));
                }
            }
            if let Some(error) = self.acquire_error.lock().unwrap().take() {
                return Err(error);
            }
            if let Some(error) = self.acquire_errors.lock().unwrap().pop_front() {
                return Err(error);
            }
            let (client, gate) = self.acquisitions.lock().unwrap().pop_front().unwrap();
            if let Some((started, release)) = gate {
                let _ = started.send(cancellation);
                release.await.unwrap();
            }
            Ok(Acquisition { health, client })
        })
    }

    fn discover_managed<'a>(
        &'a self,
        runtime: &'a VerifiedRuntime,
        _cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
        Box::pin(async {
            assert_eq!((runtime.version(), runtime.channel()), (VERSION, CHANNEL));
            let port = self.discovery.lock().unwrap().pop_front().unwrap();
            Ok(ManagedRegistration {
                path: PathBuf::from(format!("/synthetic/service-{}.json", port.unwrap_or(0))),
                present: port.is_some(),
            })
        })
    }

    fn ensure_managed<'a>(
        &'a self,
        runtime: &'a VerifiedRuntime,
        registration: &'a Path,
        _cancellation: Cancellation,
    ) -> ClientFuture<'a, Result<(), ClientError>> {
        Box::pin(async move {
            assert_eq!(runtime.version(), VERSION);
            assert_eq!(runtime.channel(), CHANNEL);
            self.ensured.fetch_add(1, Ordering::SeqCst);
            assert_eq!(registration.parent(), Some(Path::new("/synthetic")));
            Ok(())
        })
    }
}

fn fixture(
    backend: Arc<FakeBackend>,
    factory: Arc<FakeFactory>,
) -> (Lifecycle, async_channel::Receiver<Notice>) {
    let (publish, observe) = async_channel::unbounded();
    let lifecycle = Lifecycle::start(
        backend,
        factory,
        || Some("synthetic-explicit".into()),
        move |notice, _permit| {
            let _ = publish.try_send(notice);
        },
    );
    (lifecycle, observe)
}

async fn notice(observe: &async_channel::Receiver<Notice>) -> Notice {
    crate::runtime::timeout(Duration::from_secs(2), observe.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn state(observe: &async_channel::Receiver<Notice>, wanted: State) {
    loop {
        match notice(observe).await {
            Notice::State(got) if wanted == got => return,
            Notice::State(_) => {}
            _ => panic!("readiness or stale event while waiting for state: {wanted:?}"),
        }
    }
}

async fn ready(observe: &async_channel::Receiver<Notice>) -> (Ready, Arc<dyn Client>) {
    loop {
        match notice(observe).await {
            Notice::Ready { ready, client } => return (ready, client),
            Notice::State(State::Failed { error, .. }) => panic!("{error}"),
            Notice::State(_) => {}
            _ => panic!("event arrived before Ready"),
        }
    }
}

#[test]
fn lifecycle_explicit_shared_auth_prefers_primary_and_has_no_other_credential_source() {
    for (primary, alias, expected) in [
        (Some("primary"), Some("alias"), Some("primary")),
        (Some(""), Some("alias"), Some("alias")),
        (None, Some(""), None),
    ] {
        let password = shared_password(|key| match key {
            "YCODING_PASSWORD" => primary.map(str::to_owned),
            "YCODING_SERVER_PASSWORD" => alias.map(str::to_owned),
            _ => panic!("unexpected credential source"),
        });
        assert_eq!(password.as_deref(), expected);
    }
}

#[compio::test]
async fn saved_local_startup_recovers_through_the_managed_registration() {
    use crate::application::DesktopApplication;
    use crate::ui::{Application, ConnectionPhase};
    for (url, error, registered) in [
        (
            "http://127.0.0.1:42001",
            ClientError::Authentication,
            Some(49790),
        ),
        (
            "http://[::1]:42002",
            ClientError::Refused("health connection refused"),
            None,
        ),
    ] {
        let path = std::env::temp_dir().join(format!(
            "ycoding-startup-{}-{}.json",
            std::process::id(),
            registered.is_some()
        ));
        let saved = Selection::Shared(SharedOrigin::parse(url).unwrap());
        crate::preferences::Preferences::save(&path, &saved).unwrap();
        let backend = Arc::new(FakeBackend::default());
        let factory = Arc::new(FakeFactory::default());
        factory.discovery.lock().unwrap().push_back(registered);
        factory.health.lock().unwrap().extend([
            (health(90, "old"), ""),
            (health(91, "managed"), "synthetic-registered"),
        ]);
        factory
            .acquire_errors
            .lock()
            .unwrap()
            .extend([error, ClientError::ManagedStartup]);
        let app = DesktopApplication::start(backend.clone(), factory.clone(), path.clone(), None)
            .unwrap();
        let state = crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                let state = app.snapshot();
                if matches!(state.connection.phase, ConnectionPhase::Failed(_)) {
                    break state;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();
        app.shutdown();
        let stored = crate::preferences::Preferences::load(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(stored.selection(), saved);
        assert_eq!(backend.prepare_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            factory.ensured.load(Ordering::SeqCst),
            usize::from(registered.is_none())
        );
        assert_eq!(backend.launch_count.load(Ordering::SeqCst), 0);
        assert_eq!(state.settings.shared_endpoint, None);
        assert_eq!(
            state.connection.phase,
            ConnectionPhase::Failed(ClientError::ManagedStartup.to_string())
        );
    }
}

#[compio::test]
async fn lifecycle_unreachable_managed_registration_is_ensured_then_reacquired() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory.discovery.lock().unwrap().push_back(Some(49790));
    factory.health.lock().unwrap().extend([
        (health(91, "managed-stale"), "synthetic-registered"),
        (health(92, "managed-new"), "synthetic-registered"),
    ]);
    *factory.acquire_error.lock().unwrap() = Some(ClientError::Unavailable);
    let (client, events) = FakeClient::new(None);
    send_event(&events, Some(first("managed-new")));
    factory
        .acquisitions
        .lock()
        .unwrap()
        .push_back((client, None));
    let (lifecycle, observe) = fixture(backend.clone(), factory.clone());
    assert_eq!(lifecycle.connect(Selection::default()).await, Ok(()));
    let (ready, _) = ready(&observe).await;
    assert_eq!(ready.pid, 92);
    assert_eq!(factory.ensured.load(Ordering::SeqCst), 1);
    assert_eq!(backend.launch_count.load(Ordering::SeqCst), 0);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}

#[compio::test]
async fn lifecycle_reconnect_stops_when_the_replacement_managed_service_cannot_start() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory
        .discovery
        .lock()
        .unwrap()
        .extend([Some(49790), None]);
    factory.health.lock().unwrap().extend([
        (health(91, "managed-old"), "synthetic-registered"),
        (health(92, "managed-replacement"), "synthetic-registered"),
    ]);
    let (client, events) = FakeClient::new(None);
    send_event(&events, Some(first("managed-old")));
    factory
        .acquisitions
        .lock()
        .unwrap()
        .push_back((client, None));
    let (lifecycle, observe) = fixture(backend, factory.clone());
    lifecycle.connect(Selection::default()).await.unwrap();
    ready(&observe).await;

    *factory.acquire_error.lock().unwrap() = Some(ClientError::Unavailable);
    send_event(&events, None);
    state(
        &observe,
        State::Reconnecting {
            mode: Mode::Shared,
            cause: LifecycleError::Stream,
        },
    )
    .await;
    state(
        &observe,
        State::Failed {
            mode: Mode::Shared,
            error: ClientError::ManagedStartup.into(),
        },
    )
    .await;
    assert_eq!(factory.ensured.load(Ordering::SeqCst), 1);
    lifecycle.shutdown().await.unwrap();
}

#[compio::test]
async fn lifecycle_managed_ensure_then_rediscover_on_reconnect_without_owning_the_service() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory
        .discovery
        .lock()
        .unwrap()
        .extend([None, Some(49790)]);
    factory.health.lock().unwrap().extend([
        (health(91, "managed-a"), "synthetic-registered"),
        (health(92, "managed-b"), "synthetic-registered"),
    ]);
    let (first_client, first_send) = FakeClient::new(None);
    let (new_client, new_send) = FakeClient::new(None);
    factory
        .acquisitions
        .lock()
        .unwrap()
        .extend([(first_client.clone(), None), (new_client.clone(), None)]);
    send_event(&first_send, Some(first("managed-a")));
    send_event(&new_send, Some(first("managed-b")));
    let (lifecycle, observe) = fixture(backend.clone(), factory.clone());
    assert_eq!(lifecycle.connect(Selection::default()).await, Ok(()));
    let (initial, initial_client) = ready(&observe).await;
    assert_eq!(
        (initial.revision, initial.pid, initial.version.as_str()),
        (1, 91, VERSION)
    );
    let oversized = "🤍".repeat(RENDER_EVENT_BYTES / 4 + 1);
    send_event(&first_send, Some(ClientEvent::Event(oversized)));
    assert!(matches!(
        notice(&observe).await,
        Notice::Event {
            revision: 1,
            event: Event::Resync
        }
    ));
    send_event(&first_send, None);
    state(
        &observe,
        State::Reconnecting {
            mode: Mode::Shared,
            cause: LifecycleError::Stream,
        },
    )
    .await;
    let (replacement, replacement_client) = ready(&observe).await;
    assert_eq!(
        (
            replacement.revision,
            replacement.pid,
            replacement.version.as_str()
        ),
        (2, 92, VERSION)
    );
    assert!(!Arc::ptr_eq(&initial_client, &replacement_client));
    assert_eq!(backend.launch_count.load(Ordering::SeqCst), 0);
    assert_eq!(backend.prepare_count.load(Ordering::SeqCst), 2);
    assert_eq!(factory.ensured.load(Ordering::SeqCst), 1);
    assert_eq!(first_client.closes.load(Ordering::SeqCst), 1);
    assert_eq!(lifecycle.disconnect().await, Ok(()));
    assert_eq!(new_client.closes.load(Ordering::SeqCst), 1);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}

#[compio::test]
async fn lifecycle_reconnect_retries_transient_transport_and_stops_on_authentication() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory
        .health
        .lock()
        .unwrap()
        .extend((0..3).map(|_| (health(90, "explicit"), "synthetic-explicit")));
    let (client, send) = FakeClient::new(None);
    send_event(&send, Some(first("explicit")));
    factory
        .acquisitions
        .lock()
        .unwrap()
        .push_back((client.clone(), None));
    let (lifecycle, observe) = fixture(backend, factory.clone());
    let explicit = Selection::Shared(SharedOrigin::parse("https://example.test").unwrap());
    lifecycle.connect(explicit).await.unwrap();
    ready(&observe).await;
    factory.acquire_errors.lock().unwrap().extend([
        ClientError::Transport("health request timed out"),
        ClientError::Authentication,
    ]);
    send.try_send(Script {
        event: None,
        same_turn_loss: None,
        error: Some(ClientError::StreamInterrupted),
    })
    .unwrap_or_else(|_| panic!("event receiver closed"));
    let mut observed = Vec::new();
    loop {
        match notice(&observe).await {
            Notice::State(state @ State::Failed { .. }) => {
                observed.push(state);
                break;
            }
            Notice::State(state) => observed.push(state),
            _ => panic!("readiness or an event while reconnect attempts fail"),
        }
    }
    assert_eq!(
        observed,
        [
            State::Reconnecting {
                mode: Mode::Shared,
                cause: ClientError::StreamInterrupted.into(),
            },
            State::Reconnecting {
                mode: Mode::Shared,
                cause: ClientError::Transport("health request timed out").into(),
            },
            State::Failed {
                mode: Mode::Shared,
                error: ClientError::Authentication.into(),
            },
        ]
    );
    assert!(factory.acquire_errors.lock().unwrap().is_empty());
    assert_eq!(client.closes.load(Ordering::SeqCst), 1);
    lifecycle.shutdown().await.unwrap();
}

#[compio::test]
async fn lifecycle_connections_that_drop_right_after_ready_keep_backing_off() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory
        .health
        .lock()
        .unwrap()
        .extend((0..3).map(|_| (health(90, "explicit"), "synthetic-explicit")));
    let mut clients = Vec::new();
    for _ in 0..3 {
        let (client, send) = FakeClient::new(None);
        send_event(&send, Some(first("explicit")));
        factory
            .acquisitions
            .lock()
            .unwrap()
            .push_back((client, None));
        clients.push(send);
    }
    let (lifecycle, observe) = fixture(backend, factory);
    let explicit = Selection::Shared(SharedOrigin::parse("https://example.test").unwrap());
    lifecycle.connect(explicit).await.unwrap();
    let mut gaps = Vec::new();
    let mut previous = None;
    for (index, send) in clients.iter().enumerate() {
        ready(&observe).await;
        let now = std::time::Instant::now();
        if let Some(previous) = previous {
            gaps.push(now - previous);
        }
        previous = Some(now);
        if index + 1 < clients.len() {
            send_event(send, None);
        }
    }
    assert!(
        gaps[1] >= gaps[0] + Duration::from_millis(400),
        "an unstable connection reset the reconnect backoff: {gaps:?}"
    );
    lifecycle.shutdown().await.unwrap();
}

#[compio::test]
async fn lifecycle_disconnect_cancels_reconnect_without_discovery_or_stale_events() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory.discovery.lock().unwrap().push_back(Some(49000));
    factory
        .health
        .lock()
        .unwrap()
        .push_back((health(90, "shared"), "synthetic-registered"));
    let (client, send) = FakeClient::new(None);
    send_event(&send, Some(first("shared")));
    factory
        .acquisitions
        .lock()
        .unwrap()
        .push_back((client.clone(), None));
    let (lifecycle, observe) = fixture(backend.clone(), factory.clone());
    assert_eq!(lifecycle.connect(Selection::default()).await, Ok(()));
    assert_eq!(ready(&observe).await.0.revision, 1);
    send_event(&send, None);
    state(
        &observe,
        State::Reconnecting {
            mode: Mode::Shared,
            cause: LifecycleError::Stream,
        },
    )
    .await;
    send_event(&send, Some(ClientEvent::Event("stale".into())));
    assert_eq!(lifecycle.disconnect().await, Ok(()));
    state(&observe, State::Idle).await;
    assert_eq!(client.closes.load(Ordering::SeqCst), 1);
    assert_eq!(backend.launch_count.load(Ordering::SeqCst), 0);
    assert_eq!(factory.ensured.load(Ordering::SeqCst), 0);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}

#[compio::test]
async fn lifecycle_private_startup_exit_reports_a_terminal_local_error() {
    let backend = Arc::new(FakeBackend::default());
    let (waiting, entered_readiness) = oneshot::channel();
    let (_release, blocked_readiness) = oneshot::channel();
    let plan = ProcessPlan {
        ready: Some((waiting, blocked_readiness)),
        ..ProcessPlan::default()
    };
    let lost = plan.lost.clone();
    backend.plans.lock().unwrap().push_back(plan);
    let (lifecycle, observe) = fixture(backend, Arc::new(FakeFactory::default()));
    let lifecycle = Arc::new(lifecycle);
    let attempt = {
        let lifecycle = lifecycle.clone();
        crate::runtime::spawn(async move { lifecycle.connect(Selection::Own).await })
    };
    entered_readiness.await.unwrap();
    lost.cancel();
    let error = BackendError::Startup.into();
    assert_eq!(attempt.await.unwrap(), Err(error));
    state(
        &observe,
        State::Failed {
            mode: Mode::Own,
            error,
        },
    )
    .await;
    Arc::try_unwrap(lifecycle)
        .ok()
        .unwrap()
        .shutdown()
        .await
        .unwrap();
}

#[compio::test]
async fn lifecycle_live_child_reconnects_in_place_and_explicit_restart_after_exit_gets_a_new_revision()
 {
    let backend = Arc::new(FakeBackend::default());
    let plan = ProcessPlan::default();
    let stopped = plan.lost.clone();
    let retired = plan.retired.clone();
    backend
        .plans
        .lock()
        .unwrap()
        .extend([plan, ProcessPlan::default()]);
    let factory = Arc::new(FakeFactory::default());
    factory.health.lock().unwrap().extend([
        (health(PID, "private"), "synthetic-own"),
        (health(PID, "private"), "synthetic-own"),
        (health(PID, "restarted"), "synthetic-own"),
    ]);
    let (first_client, first_send) = FakeClient::new(None);
    let (reconnected_client, reconnected_send) = FakeClient::new(None);
    let (restarted_client, restarted_send) = FakeClient::new(None);
    for (send, epoch) in [
        (&first_send, "private"),
        (&reconnected_send, "private"),
        (&restarted_send, "restarted"),
    ] {
        send_event(send, Some(first(epoch)));
    }
    factory.acquisitions.lock().unwrap().extend([
        (first_client, None),
        (reconnected_client, None),
        (restarted_client, None),
    ]);
    let (lifecycle, observe) = fixture(backend.clone(), factory.clone());
    assert_eq!(lifecycle.connect(Selection::Own).await, Ok(()));
    assert_eq!(ready(&observe).await.0.revision, 1);
    send_event(&first_send, None);
    state(
        &observe,
        State::Reconnecting {
            mode: Mode::Own,
            cause: LifecycleError::Stream,
        },
    )
    .await;
    assert_eq!(ready(&observe).await.0.revision, 2);
    assert_eq!(retired.load(Ordering::SeqCst), 0);
    assert_eq!(backend.launch_count.load(Ordering::SeqCst), 1);
    stopped.cancel();
    state(
        &observe,
        State::Failed {
            mode: Mode::Own,
            error: BackendError::Stopped.into(),
        },
    )
    .await;
    assert_eq!(lifecycle.connect(Selection::Own).await, Ok(()));
    assert_eq!(ready(&observe).await.0.revision, 3);
    assert_eq!(retired.load(Ordering::SeqCst), 1);
    assert_eq!(backend.launch_count.load(Ordering::SeqCst), 2);
    assert_eq!(factory.ensured.load(Ordering::SeqCst), 0);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}

#[compio::test]
async fn lifecycle_different_version_managed_service_is_reused() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory.discovery.lock().unwrap().push_back(Some(49000));
    factory.health.lock().unwrap().push_back((
        Health {
            version: "0.13.2".into(),
            ..health(90, "older")
        },
        "synthetic-registered",
    ));
    let (client, events) = FakeClient::new(None);
    send_event(&events, Some(first("older")));
    factory
        .acquisitions
        .lock()
        .unwrap()
        .push_back((client.clone(), None));
    let (lifecycle, observe) = fixture(backend.clone(), factory.clone());
    assert_eq!(lifecycle.connect(Selection::default()).await, Ok(()));
    let (connected, _) = ready(&observe).await;
    assert_eq!(
        connected,
        Ready {
            revision: 1,
            mode: Mode::Shared,
            version: "0.13.2".into(),
            pid: 90,
        }
    );
    assert_eq!(factory.ensured.load(Ordering::SeqCst), 0);
    assert_eq!(backend.prepare_count.load(Ordering::SeqCst), 1);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
    assert_eq!(client.closes.load(Ordering::SeqCst), 1);
}

#[compio::test]
async fn lifecycle_incompatible_managed_service_is_left_running() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory.discovery.lock().unwrap().push_back(Some(49000));
    for _ in 0..2 {
        factory
            .health
            .lock()
            .unwrap()
            .push_back((health(90, "mismatched"), "synthetic-registered"));
        factory
            .acquire_errors
            .lock()
            .unwrap()
            .push_back(ClientError::Incompatible);
    }
    let (lifecycle, observe) = fixture(backend.clone(), factory.clone());
    assert_eq!(
        lifecycle.connect(Selection::default()).await,
        Err(ClientError::Incompatible.into())
    );
    state(
        &observe,
        State::Failed {
            mode: Mode::Shared,
            error: ClientError::Incompatible.into(),
        },
    )
    .await;
    assert_eq!(factory.ensured.load(Ordering::SeqCst), 1);
    assert_eq!(backend.prepare_count.load(Ordering::SeqCst), 1);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}

#[compio::test]
async fn lifecycle_private_pid_and_authoritative_runtime_version_must_match() {
    for (reply, expected) in [
        (health(PID + 1, "private"), LifecycleError::Ownership),
        (
            Health {
                version: "0.1.0".into(),
                ..health(PID, "private")
            },
            LifecycleError::Version,
        ),
    ] {
        let backend = Arc::new(FakeBackend::default());
        let plan = ProcessPlan::default();
        let retired = plan.retired.clone();
        backend.plans.lock().unwrap().push_back(plan);
        let factory = Arc::new(FakeFactory::default());
        factory
            .health
            .lock()
            .unwrap()
            .push_back((reply, "synthetic-own"));
        let (client, _events) = FakeClient::new(None);
        factory
            .acquisitions
            .lock()
            .unwrap()
            .push_back((client.clone(), None));
        let (lifecycle, observe) = fixture(backend, factory);
        assert_eq!(lifecycle.connect(Selection::Own).await, Err(expected));
        state(
            &observe,
            State::Failed {
                mode: Mode::Own,
                error: expected,
            },
        )
        .await;
        assert_eq!(retired.load(Ordering::SeqCst), 1);
        assert_eq!(client.closes.load(Ordering::SeqCst), 1);
        assert_eq!(lifecycle.shutdown().await, Ok(()));
    }
}

#[compio::test]
async fn lifecycle_shared_ready_demands_the_first_acknowledgment_match_health() {
    for signal in [
        Some(first("stale")),
        Some(ClientEvent::Event("not connected".into())),
        None,
    ] {
        let backend = Arc::new(FakeBackend::default());
        let factory = Arc::new(FakeFactory::default());
        factory
            .health
            .lock()
            .unwrap()
            .push_back((health(90, "explicit"), "synthetic-explicit"));
        let (client, send) = FakeClient::new(None);
        send_event(&send, signal);
        factory
            .acquisitions
            .lock()
            .unwrap()
            .push_back((client.clone(), None));
        let (lifecycle, observe) = fixture(backend.clone(), factory);
        let explicit = Selection::Shared(SharedOrigin::parse("https://example.test").unwrap());
        assert_eq!(
            lifecycle.connect(explicit).await,
            Err(LifecycleError::FirstEvent)
        );
        state(
            &observe,
            State::Failed {
                mode: Mode::Shared,
                error: LifecycleError::FirstEvent,
            },
        )
        .await;
        assert_eq!(client.closes.load(Ordering::SeqCst), 1);
        assert_eq!(backend.launch_count.load(Ordering::SeqCst), 0);
        assert_eq!(lifecycle.shutdown().await, Ok(()));
    }
}

#[compio::test]
async fn lifecycle_subscription_error_and_missing_ack_close_without_readiness() {
    for subscription_fails in [true, false] {
        let backend = Arc::new(FakeBackend::default());
        let factory = Arc::new(FakeFactory::default());
        factory
            .health
            .lock()
            .unwrap()
            .push_back((health(90, "explicit"), "synthetic-explicit"));
        let (client, send) = FakeClient::new(None);
        if subscription_fails {
            send.try_send(Script {
                event: None,
                same_turn_loss: None,
                error: Some(ClientError::Protocol),
            })
            .unwrap_or_else(|_| panic!("event receiver closed"));
        }
        factory
            .acquisitions
            .lock()
            .unwrap()
            .push_back((client.clone(), None));
        let (lifecycle, observe) = fixture(backend.clone(), factory);
        let selection = Selection::Shared(SharedOrigin::parse("https://example.test").unwrap());
        let error = if subscription_fails {
            LifecycleError::Client(ClientError::Protocol)
        } else {
            LifecycleError::FirstEvent
        };
        assert_eq!(lifecycle.connect(selection).await, Err(error));
        state(
            &observe,
            State::Failed {
                mode: Mode::Shared,
                error,
            },
        )
        .await;
        assert_eq!(client.closes.load(Ordering::SeqCst), 1);
        assert_eq!(backend.launch_count.load(Ordering::SeqCst), 0);
        assert_eq!(lifecycle.shutdown().await, Ok(()));
        drop(send);
    }
}

#[compio::test]
async fn lifecycle_switch_during_first_ack_closes_old_subscription_before_ready() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory.health.lock().unwrap().extend([
        (health(90, "old"), "synthetic-explicit"),
        (health(91, "new"), "synthetic-explicit"),
    ]);
    let (old, old_send) = FakeClient::new(None);
    let (new, new_send) = FakeClient::new(None);
    send_event(&new_send, Some(first("new")));
    factory
        .acquisitions
        .lock()
        .unwrap()
        .extend([(old.clone(), None), (new.clone(), None)]);
    let (lifecycle, observe) = fixture(backend, factory);
    let selection = || Selection::Shared(SharedOrigin::parse("https://example.test").unwrap());
    let (cancelled, replacement) = futures_util::join!(lifecycle.connect(selection()), async {
        crate::runtime::timeout(Duration::from_secs(1), async {
            loop {
                if old.events.try_lock().is_none() {
                    break;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();
        lifecycle.connect(selection()).await
    });
    assert_eq!(cancelled, Err(LifecycleError::Cancelled));
    assert_eq!(replacement, Ok(()));
    assert_eq!(old.closes.load(Ordering::SeqCst), 1);
    let connected = ready(&observe).await.0;
    assert_eq!((connected.revision, connected.pid), (1, 91));
    assert_eq!(lifecycle.shutdown().await, Ok(()));
    assert_eq!(new.closes.load(Ordering::SeqCst), 1);
    drop(old_send);
}

#[compio::test]
async fn lifecycle_same_turn_owned_exit_fences_readiness_and_event_publication() {
    for was_ready in [false, true] {
        let backend = Arc::new(FakeBackend::default());
        let plan = ProcessPlan::default();
        let lost = plan.lost.clone();
        let retired = plan.retired.clone();
        backend.plans.lock().unwrap().push_back(plan);
        let factory = Arc::new(FakeFactory::default());
        let (client, send) = FakeClient::new(None);
        factory
            .health
            .lock()
            .unwrap()
            .push_back((health(PID, "private"), "synthetic-own"));
        factory
            .acquisitions
            .lock()
            .unwrap()
            .push_back((client.clone(), None));
        let (lifecycle, observe) = fixture(backend.clone(), factory);
        if was_ready {
            send_event(&send, Some(first("private")));
            assert_eq!(lifecycle.connect(Selection::Own).await, Ok(()));
            assert_eq!(ready(&observe).await.0.revision, 1);
        }
        let event = if was_ready {
            ClientEvent::Event("stale after exit".into())
        } else {
            first("private")
        };
        assert!(
            send.try_send(Script {
                event: Some(event),
                same_turn_loss: Some(lost),
                error: None,
            })
            .is_ok()
        );
        let stopped = LifecycleError::Backend(BackendError::Stopped);
        if !was_ready {
            assert_eq!(lifecycle.connect(Selection::Own).await, Err(stopped));
        }
        state(
            &observe,
            State::Failed {
                mode: Mode::Own,
                error: stopped,
            },
        )
        .await;
        assert_eq!(lifecycle.disconnect().await, Err(stopped));
        assert_eq!(lifecycle.disconnect().await, Err(stopped));
        assert_eq!(retired.load(Ordering::SeqCst), 1);
        assert_eq!(client.closes.load(Ordering::SeqCst), 1);
        assert_eq!(backend.launch_count.load(Ordering::SeqCst), 1);
        assert_eq!(lifecycle.shutdown().await, Err(stopped));
    }
}

#[compio::test]
async fn lifecycle_switch_joins_late_acquisition_before_retirement_and_replacement() {
    let backend = Arc::new(FakeBackend::default());
    let plan = ProcessPlan::default();
    let retired = plan.retired.clone();
    backend.plans.lock().unwrap().push_back(plan);
    let factory = Arc::new(FakeFactory::default());
    factory.discovery.lock().unwrap().push_back(Some(49123));
    factory.health.lock().unwrap().extend([
        (health(PID, "private"), "synthetic-own"),
        (health(99, "shared"), "synthetic-registered"),
    ]);
    let (late, _events) = FakeClient::new(None);
    let (replacement, send) = FakeClient::new(None);
    send_event(&send, Some(first("shared")));
    let (entered, entry) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    factory
        .acquisitions
        .lock()
        .unwrap()
        .extend([(late.clone(), Some((entered, gate))), (replacement, None)]);
    let (lifecycle, observe) = fixture(backend, factory);
    let (cancelled, switched) = futures_util::join!(lifecycle.connect(Selection::Own), async {
        let cancellation = entry.await.unwrap();
        let mut switching = std::pin::pin!(lifecycle.connect(Selection::default()).fuse());
        let mut disconnecting =
            std::pin::pin!(state(&observe, State::Disconnecting { mode: Mode::Own }).fuse());
        futures_util::select! {
            _ = switching => panic!("replacement settled before acquisition joined"),
            _ = disconnecting => {},
        }
        assert!(cancellation.is_cancelled());
        assert_eq!(late.closes.load(Ordering::SeqCst), 0);
        release.send(()).unwrap();
        switching.await
    });
    assert_eq!(cancelled, Err(LifecycleError::Cancelled));
    assert_eq!(switched, Ok(()));
    let connected = ready(&observe).await.0;
    assert_eq!(
        (connected.revision, connected.mode, connected.pid),
        (1, Mode::Shared, 99)
    );
    assert_eq!(late.closes.load(Ordering::SeqCst), 1);
    assert_eq!(retired.load(Ordering::SeqCst), 1);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}

#[compio::test]
async fn lifecycle_switch_before_stdio_readiness_retires_the_spawn_without_publishing() {
    let backend = Arc::new(FakeBackend::default());
    let (waiting, started) = oneshot::channel();
    let (complete_readiness, blocked_readiness) = oneshot::channel();
    let plan = ProcessPlan {
        ready: Some((waiting, blocked_readiness)),
        ..ProcessPlan::default()
    };
    let retired = plan.retired.clone();
    backend.plans.lock().unwrap().push_back(plan);
    let factory = Arc::new(FakeFactory::default());
    factory.discovery.lock().unwrap().push_back(Some(49123));
    factory
        .health
        .lock()
        .unwrap()
        .push_back((health(99, "shared"), "synthetic-registered"));
    let (replacement, send) = FakeClient::new(None);
    send_event(&send, Some(first("shared")));
    factory
        .acquisitions
        .lock()
        .unwrap()
        .push_back((replacement, None));
    let (lifecycle, observe) = fixture(backend, factory);
    let (cancelled, switched) = futures_util::join!(lifecycle.connect(Selection::Own), async {
        started.await.unwrap();
        lifecycle.connect(Selection::default()).await
    });
    assert_eq!(cancelled, Err(LifecycleError::Cancelled));
    assert_eq!(switched, Ok(()));
    assert!(complete_readiness.send(()).is_err());
    let connected = ready(&observe).await.0;
    assert_eq!(
        (connected.revision, connected.mode, connected.pid),
        (1, Mode::Shared, 99)
    );
    assert_eq!(retired.load(Ordering::SeqCst), 1);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}

#[compio::test]
async fn lifecycle_concurrent_disconnect_waits_for_the_same_retirement() {
    let backend = Arc::new(FakeBackend::default());
    let (started, entry) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    let plan = ProcessPlan {
        retirement_gate: Some((started, gate)),
        ..ProcessPlan::default()
    };
    let retired = plan.retired.clone();
    backend.plans.lock().unwrap().push_back(plan);
    let factory = Arc::new(FakeFactory::default());
    factory
        .health
        .lock()
        .unwrap()
        .push_back((health(PID, "private"), "synthetic-own"));
    let (client, send) = FakeClient::new(None);
    send_event(&send, Some(first("private")));
    factory
        .acquisitions
        .lock()
        .unwrap()
        .push_back((client.clone(), None));
    let (lifecycle, observe) = fixture(backend, factory);
    assert_eq!(lifecycle.connect(Selection::Own).await, Ok(()));
    ready(&observe).await;
    let (first, second) = futures_util::join!(lifecycle.disconnect(), async {
        entry.await.unwrap();
        let mut disconnect = std::pin::pin!(lifecycle.disconnect().fuse());
        let mut yielded = std::pin::pin!(crate::runtime::yield_now().fuse());
        futures_util::select! {
            _ = disconnect => panic!("disconnect settled before child retirement"),
            _ = yielded => {},
        }
        assert_eq!(retired.load(Ordering::SeqCst), 1);
        release.send(()).unwrap();
        disconnect.await
    });
    assert_eq!(first, Ok(()));
    assert_eq!(second, Ok(()));
    assert_eq!(retired.load(Ordering::SeqCst), 1);
    assert_eq!(client.closes.load(Ordering::SeqCst), 1);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}

#[compio::test]
async fn lifecycle_late_retirement_requires_a_joined_close_and_confirmed_child() {
    async fn delayed_close(child: Result<(), BackendError>, close: Option<ClientError>) {
        let backend = Arc::new(FakeBackend::default());
        let plan = ProcessPlan {
            retirement: child,
            ..ProcessPlan::default()
        };
        let retired = plan.retired.clone();
        backend.plans.lock().unwrap().push_back(plan);
        let factory = Arc::new(FakeFactory::default());
        factory.discovery.lock().unwrap().push_back(Some(49124));
        factory.health.lock().unwrap().extend([
            (health(PID, "old"), "synthetic-own"),
            (health(93, "new"), "synthetic-registered"),
        ]);
        let (old, events) = FakeClient::new(close);
        let closes = old.closes.clone();
        let (release, gate) = oneshot::channel();
        *old.close_gate.lock().unwrap() = Some(gate);
        send_event(&events, Some(first("old")));
        let (new, new_events) = FakeClient::new(None);
        send_event(&new_events, Some(first("new")));
        factory
            .acquisitions
            .lock()
            .unwrap()
            .extend([(old, None), (new.clone(), None)]);
        let (lifecycle, observe) = fixture(backend.clone(), factory.clone());
        lifecycle.connect(Selection::Own).await.unwrap();
        assert_eq!(ready(&observe).await.0.revision, 1);
        send_event(&events, None);
        state(
            &observe,
            State::Reconnecting {
                mode: Mode::Own,
                cause: LifecycleError::Stream,
            },
        )
        .await;
        let failure = if child == Err(BackendError::Unconfirmed) {
            BackendError::Unconfirmed.into()
        } else {
            LifecycleError::NativeRetirement
        };
        assert_eq!(lifecycle.disconnect().await, Err(failure));
        state(
            &observe,
            State::Failed {
                mode: Mode::Own,
                error: failure,
            },
        )
        .await;
        assert_eq!(lifecycle.connect(Selection::default()).await, Err(failure));
        assert_eq!(backend.prepare_count.load(Ordering::SeqCst), 1);
        assert_eq!(factory.acquisitions.lock().unwrap().len(), 1);
        assert_eq!(retired.load(Ordering::SeqCst), 1);
        send_event(&events, Some(ClientEvent::Event("stale".into())));
        release.send(()).unwrap();
        runtime::timeout(Duration::from_secs(2), events.closed())
            .await
            .unwrap();
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        if close.is_some() || child == Err(BackendError::Unconfirmed) {
            assert_eq!(lifecycle.connect(Selection::default()).await, Err(failure));
            assert_eq!(lifecycle.shutdown().await, Err(failure));
            assert_eq!(backend.prepare_count.load(Ordering::SeqCst), 1);
            return;
        }
        assert_eq!(lifecycle.disconnect().await, child.map_err(Into::into));
        if let Err(error) = child {
            state(
                &observe,
                State::Failed {
                    mode: Mode::Own,
                    error: error.into(),
                },
            )
            .await;
        }
        assert_eq!(lifecycle.connect(Selection::default()).await, Ok(()));
        let (connected, _) = ready(&observe).await;
        assert_eq!((connected.revision, connected.pid), (2, 93));
        assert_eq!(backend.launch_count.load(Ordering::SeqCst), 1);
        assert_eq!(backend.prepare_count.load(Ordering::SeqCst), 2);
        assert_eq!(lifecycle.shutdown().await, Ok(()));
        assert_eq!(new.closes.load(Ordering::SeqCst), 1);
    }
    futures_util::join!(
        delayed_close(Ok(()), None),
        delayed_close(Ok(()), Some(ClientError::Close)),
        delayed_close(Err(BackendError::Unconfirmed), None),
        delayed_close(Err(BackendError::Stopped), None),
    );
}

#[compio::test]
async fn lifecycle_shutdown_during_an_unconfirmed_close_releases_the_retirement_task() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory.discovery.lock().unwrap().push_back(Some(49125));
    factory
        .health
        .lock()
        .unwrap()
        .push_back((health(93, "old"), "synthetic-registered"));
    let (old, events) = FakeClient::new(None);
    let (release, gate) = oneshot::channel();
    *old.close_gate.lock().unwrap() = Some(gate);
    send_event(&events, Some(first("old")));
    factory.acquisitions.lock().unwrap().push_back((old, None));
    let (lifecycle, observe) = fixture(backend, factory);
    lifecycle.connect(Selection::default()).await.unwrap();
    ready(&observe).await;
    assert_eq!(
        lifecycle.disconnect().await,
        Err(LifecycleError::NativeRetirement)
    );
    assert!(!release.is_canceled());
    assert_eq!(
        runtime::timeout(Duration::from_secs(2), lifecycle.shutdown())
            .await
            .unwrap(),
        Err(LifecycleError::NativeRetirement)
    );
    assert!(release.is_canceled());
    assert!(events.is_closed());
}

#[compio::test]
async fn lifecycle_late_acquisition_closes_once_without_replaying_the_cancelled_switch() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory.health.lock().unwrap().extend([
        (health(90, "late"), "synthetic-explicit"),
        (health(91, "retry"), "synthetic-explicit"),
    ]);
    let (late, events) = FakeClient::new(None);
    let closes = late.closes.clone();
    send_event(&events, Some(first("late")));
    let (entered, entry) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    let (retry, retry_events) = FakeClient::new(None);
    send_event(&retry_events, Some(first("retry")));
    factory
        .acquisitions
        .lock()
        .unwrap()
        .extend([(late, Some((entered, gate))), (retry, None)]);
    let (lifecycle, observe) = fixture(backend.clone(), factory);
    let explicit = || Selection::Shared(SharedOrigin::parse("https://example.test").unwrap());
    let (first, switched) = futures_util::join!(lifecycle.connect(explicit()), async {
        let lifetime = entry.await.unwrap();
        let result = lifecycle.connect(Selection::Own).await;
        assert!(lifetime.is_cancelled());
        result
    });
    assert_eq!(first, Err(LifecycleError::NativeRetirement));
    assert_eq!(switched, first);
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    state(
        &observe,
        State::Failed {
            mode: Mode::Own,
            error: LifecycleError::NativeRetirement,
        },
    )
    .await;
    release.send(()).unwrap();
    runtime::timeout(Duration::from_secs(2), events.closed())
        .await
        .unwrap();
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert_eq!(lifecycle.connect(explicit()).await, Ok(()));
    let (connected, _) = ready(&observe).await;
    assert_eq!((connected.revision, connected.pid), (1, 91));
    assert_eq!(backend.prepare_count.load(Ordering::SeqCst), 0);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}

#[test]
fn lifecycle_reconnect_does_not_retry_handshake_protocol_errors() {
    for reason in [
        "MoQ handshake protocol violation",
        "MoQ handshake subprotocol mismatch",
        "MoQ handshake TLS failure",
    ] {
        assert!(
            !transient(&ClientError::Transport(reason).into()),
            "{reason}"
        );
    }
    assert!(transient(
        &ClientError::Transport("MoQ handshake timeout").into()
    ));
}

#[compio::test]
async fn lifecycle_unconfirmed_child_or_native_close_refuses_every_replacement() {
    for child_fails in [false, true] {
        let backend = Arc::new(FakeBackend::default());
        let plan = ProcessPlan {
            retirement: if child_fails {
                Err(BackendError::Unconfirmed)
            } else {
                Ok(())
            },
            ..ProcessPlan::default()
        };
        let retired = plan.retired.clone();
        backend.plans.lock().unwrap().push_back(plan);
        let factory = Arc::new(FakeFactory::default());
        factory
            .health
            .lock()
            .unwrap()
            .push_back((health(PID, "private"), "synthetic-own"));
        let (client, send) = FakeClient::new((!child_fails).then_some(ClientError::Close));
        send_event(&send, Some(first("private")));
        factory
            .acquisitions
            .lock()
            .unwrap()
            .push_back((client.clone(), None));
        let (lifecycle, _observe) = fixture(backend.clone(), factory);
        assert_eq!(lifecycle.connect(Selection::Own).await, Ok(()));
        let failure = if child_fails {
            BackendError::Unconfirmed.into()
        } else {
            LifecycleError::NativeRetirement
        };
        assert_eq!(lifecycle.disconnect().await, Err(failure));
        assert_eq!(lifecycle.disconnect().await, Err(failure));
        assert_eq!(lifecycle.connect(Selection::Own).await, Err(failure));
        assert_eq!(lifecycle.connect(Selection::default()).await, Err(failure));
        assert_eq!(backend.launch_count.load(Ordering::SeqCst), 1);
        assert_eq!(retired.load(Ordering::SeqCst), 1);
        assert_eq!(client.closes.load(Ordering::SeqCst), 1);
        assert_eq!(lifecycle.shutdown().await, Err(failure));
    }
}

#[compio::test]
async fn lifecycle_connect_failure_without_retirement_receipt_blocks_replacement() {
    for error in [
        ClientError::Close,
        ClientError::Transport("protocol owner stopped without a retirement receipt"),
    ] {
        let backend = Arc::new(FakeBackend::default());
        let factory = Arc::new(FakeFactory::default());
        factory
            .health
            .lock()
            .unwrap()
            .push_back((health(90, "explicit"), "synthetic-explicit"));
        *factory.acquire_error.lock().unwrap() = Some(error);
        let (lifecycle, _observe) = fixture(backend.clone(), factory);
        let explicit = || Selection::Shared(SharedOrigin::parse("https://example.test").unwrap());
        let failure = Err(LifecycleError::NativeRetirement);
        assert_eq!(lifecycle.connect(explicit()).await, failure);
        assert_eq!(lifecycle.disconnect().await, failure);
        assert_eq!(lifecycle.connect(Selection::Own).await, failure);
        assert_eq!(backend.prepare_count.load(Ordering::SeqCst), 0);
        assert_eq!(lifecycle.shutdown().await, failure);
    }
}

#[compio::test]
async fn lifecycle_pre_spawn_validation_failure_allows_explicit_retry() {
    let backend = Arc::new(FakeBackend::default());
    *backend.prepare_error.lock().unwrap() = Some(ResourceError::Inventory);
    backend
        .plans
        .lock()
        .unwrap()
        .push_back(ProcessPlan::default());
    let factory = Arc::new(FakeFactory::default());
    factory
        .health
        .lock()
        .unwrap()
        .push_back((health(PID, "private"), "synthetic-own"));
    let (client, send) = FakeClient::new(None);
    send_event(&send, Some(first("private")));
    factory
        .acquisitions
        .lock()
        .unwrap()
        .push_back((client, None));
    let (lifecycle, _observe) = fixture(backend.clone(), factory);
    assert_eq!(
        lifecycle.connect(Selection::Own).await,
        Err(BackendError::Resource(ResourceError::Inventory).into())
    );
    assert_eq!(backend.launch_count.load(Ordering::SeqCst), 0);
    assert_eq!(lifecycle.connect(Selection::Own).await, Ok(()));
    assert_eq!(backend.launch_count.load(Ordering::SeqCst), 1);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}

#[compio::test]
async fn stalled_renderer_bounds_events_and_allows_disconnect() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory.discovery.lock().unwrap().push_back(Some(49790));
    factory
        .health
        .lock()
        .unwrap()
        .push_back((health(91, "managed"), "synthetic-registered"));
    let (client, send) = FakeClient::new(None);
    factory
        .acquisitions
        .lock()
        .unwrap()
        .push_back((client, None));
    send_event(&send, Some(first("managed")));
    let (tx, rx) = async_channel::unbounded();
    let lifecycle = Lifecycle::start(
        backend,
        factory,
        || Some("synthetic-explicit".into()),
        move |notice, permit| {
            let _ = tx.try_send((notice, permit));
        },
    );
    lifecycle.connect(Selection::default()).await.unwrap();
    for n in 0..RENDER_EVENT_SLOTS + 2 {
        send_event(&send, Some(ClientEvent::Event(n.to_string())));
    }
    let mut held = Vec::new();
    while held.len() < RENDER_EVENT_SLOTS {
        let (notice, permit) = crate::runtime::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let Notice::Event {
            event: Event::Native(text),
            ..
        } = notice
        {
            assert_eq!(text, held.len().to_string());
            held.push(permit.unwrap());
        }
    }
    assert!(rx.try_recv().is_err());
    held.pop();
    let (notice, permit) = crate::runtime::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(notice, Notice::Event { event: Event::Native(text), .. } if text == RENDER_EVENT_SLOTS.to_string())
    );
    held.push(permit.unwrap());
    crate::runtime::timeout(Duration::from_secs(2), lifecycle.disconnect())
        .await
        .unwrap()
        .unwrap();
    lifecycle.shutdown().await.unwrap();
}

#[compio::test]
async fn lifecycle_a_refused_explicit_endpoint_fails_without_replacing_or_starting_a_backend() {
    let backend = Arc::new(FakeBackend::default());
    let factory = Arc::new(FakeFactory::default());
    factory
        .health
        .lock()
        .unwrap()
        .push_back((health(91, "unused"), "synthetic-explicit"));
    *factory.acquire_error.lock().unwrap() =
        Some(ClientError::Refused("health connection refused"));
    let (lifecycle, observe) = fixture(backend.clone(), factory.clone());
    let explicit = SharedOrigin::parse("http://127.0.0.1:42189").unwrap();
    let refused: LifecycleError = ClientError::Refused("health connection refused").into();
    assert_eq!(
        lifecycle.connect(Selection::Shared(explicit)).await,
        Err(refused)
    );
    state(
        &observe,
        State::Failed {
            mode: Mode::Shared,
            error: refused,
        },
    )
    .await;
    assert!(factory.health.lock().unwrap().is_empty(), "one acquisition");
    assert_eq!(backend.prepare_count.load(Ordering::SeqCst), 0);
    assert_eq!(backend.launch_count.load(Ordering::SeqCst), 0);
    assert_eq!(factory.ensured.load(Ordering::SeqCst), 0);
    assert_eq!(lifecycle.shutdown().await, Ok(()));
}
