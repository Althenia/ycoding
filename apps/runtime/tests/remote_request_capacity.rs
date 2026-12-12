mod connector_support;
mod support;

use connector_support::Relay;
use maitake_sync::WaitQueue;
use prost::{Message, Name};
use see::sync as watch;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use support::{machine, operation, services};
use ycoding_core::remote::Device;
use ycoding_protocol::{OPERATIONS, connection::Budgets, decode_strict, limits, v5};
use ycoding_runtime::{
    Dispatcher, Environment, LocalAuth, Subscriptions,
    connector::{
        Connector, Control, Credential, Credentials, Enrolled, Error, Preference, Settings, State,
    },
};

static GLOBAL_POOL: maitake_sync::Mutex<()> = maitake_sync::Mutex::new(());

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

struct Saved(Arc<AtomicBool>);

impl Preference for Saved {
    fn load(&self) -> ycoding_runtime::Boxed<Result<bool, Error>> {
        let value = self.0.load(Ordering::Acquire);
        Box::pin(async move { Ok(value) })
    }
    fn save(&self, value: bool) -> ycoding_runtime::Boxed<Result<(), Error>> {
        self.0.store(value, Ordering::Release);
        Box::pin(async { Ok(()) })
    }
}

struct Access(String);

impl Credentials for Access {
    fn enrolled(&self) -> ycoding_runtime::Boxed<Result<Enrolled, Error>> {
        let enrolled = Enrolled::new(&self.0, "device-a".into());
        Box::pin(async move { enrolled })
    }
    fn access(&self) -> ycoding_runtime::Boxed<Result<Credential, Error>> {
        let origin = self.0.clone();
        Box::pin(async move {
            Ok(Credential::new(
                "stand-in-token".into(),
                now() + 60_000,
                origin,
                "device-a".into(),
            ))
        })
    }
}

async fn start(relay: &Relay, dispatcher: Dispatcher) -> (Control, Connector) {
    let control = Control::load(
        Arc::new(Saved(Arc::new(AtomicBool::new(false)))),
        Device::new(&std::env::temp_dir().join("ycoding-remote-capacity-unenrolled")).unwrap(),
    )
    .await;
    let mut settings = Settings::new(Arc::new(Access(relay.origin())));
    settings.reconnect_initial = Duration::from_millis(30);
    settings.reconnect_max = Duration::from_millis(100);
    settings.read_bound = Duration::from_millis(500);
    let mut services = services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().remote = Some(control.clone());
    let environment = Arc::new(Environment {
        services,
        urls: Vec::new(),
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let connector =
        Connector::start(control.clone(), settings, environment, Arc::new(dispatcher)).unwrap();
    control.set(true).await.unwrap();
    let mut observer = control.observe();
    ycoding_core::exec::timeout(
        connector_support::WAIT,
        observer.wait_for(|(_, value)| value.state == State::On),
    )
    .await
    .unwrap()
    .unwrap();
    (control, connector)
}

fn list() -> Vec<u8> {
    v5::WorkspaceListRequest {
        payload: Default::default(),
    }
    .encode_to_vec()
}

fn settled(frame: &v5::Frame, id: &str) -> bool {
    matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == id)
}

#[compio::test]
async fn a_cancelled_mutation_holding_handler_capacity_refuses_only_the_next_request() {
    let _global = GLOBAL_POOL.lock().await;
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(WaitQueue::new());
    let (release, released) = watch::channel(false);
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle("workspace.list", |_, _: v5::WorkspaceListRequest| async {
            Ok(v5::WorkspaceListResult {
                data: v5::WorkspaceListResultData { items: Vec::new() },
            })
        })
        .unwrap();
    let count = calls.clone();
    let started = entered.clone();
    dispatcher
        .handle("keepAwake.set", move |_, _: v5::KeepAwakeSetRequest| {
            let count = count.clone();
            let started = started.clone();
            let mut released = released.clone();
            async move {
                count.fetch_add(1, Ordering::AcqRel);
                started.wake();
                let _ = released.wait_for(|value| *value).await;
                Ok(v5::KeepAwakeSetResult {
                    data: v5::KeepAwakeStatus {
                        state: 3,
                        message: None,
                        ..Default::default()
                    },
                })
            }
        })
        .unwrap();
    let (_control, connector) = start(&relay, dispatcher).await;
    let opening = relay.opening().await;
    let keep_awake = operation("keepAwake.set").operation_id;
    let payload = v5::KeepAwakeSetRequest {
        payload: v5::KeepAwakeSetRequestPayload { enabled: true },
    }
    .encode_to_vec();
    let running = opening
        .request(keep_awake, machine(), payload.clone())
        .await;
    ycoding_core::exec::timeout(connector_support::WAIT, entered.wait())
        .await
        .unwrap()
        .unwrap();
    let cancelled = opening.cancel(running).await;
    relay
        .matching(opening.generation, |frame| {
            frame
                .tiny_consumed_through
                .is_some_and(|ordinal| ordinal >= cancelled)
        })
        .await;
    let mut queued = Vec::new();
    for _ in 1..limits::PENDING_REQUESTS {
        queued.push(
            opening
                .request(keep_awake, machine(), payload.clone())
                .await,
        );
    }
    let isolated_read = opening
        .request(operation("workspace.list").operation_id, machine(), list())
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &isolated_read))
        .await;
    assert!(
        matches!(
            frame.body,
            Some(v5::frame::Body::Result(v5::Result {
                outcome: Some(v5::result::Outcome::Success(_)),
                ..
            }))
        ),
        "a read uses dedicated read capacity even while write slots are full"
    );

    let refused = opening
        .request(keep_awake, machine(), payload.clone())
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &refused))
        .await;
    let Some(v5::frame::Body::Result(result)) = frame.body else {
        unreachable!();
    };
    let Some(v5::result::Outcome::Error(error)) = result.outcome else {
        panic!("a mutation beyond write handler capacity settles with a typed failure");
    };
    assert!(
        operation("keepAwake.set")
            .error_types
            .contains(&error.type_name),
        "unexpected error type: {}",
        error.type_name
    );

    let _ = release.send_replace(true);
    for id in &queued {
        relay
            .matching(opening.generation, |frame| settled(frame, id))
            .await;
    }
    let read = opening
        .request(operation("workspace.list").operation_id, machine(), list())
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &read))
        .await;
    assert!(matches!(
        frame.body,
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(_)),
            ..
        }))
    ));
    assert_eq!(relay.upgrades(), 1, "the relay connection stays open");
    assert_eq!(
        calls.load(Ordering::Acquire),
        limits::PENDING_REQUESTS as usize
    );
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn a_read_no_core_can_serve_settles_unavailable_without_closing_the_connection() {
    let _global = GLOBAL_POOL.lock().await;
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle("workspace.list", |_, _: v5::WorkspaceListRequest| async {
            Ok(v5::WorkspaceListResult {
                data: v5::WorkspaceListResultData { items: Vec::new() },
            })
        })
        .unwrap();
    let (_control, connector) = start(&relay, dispatcher).await;
    let opening = relay.opening().await;
    let list_operation = operation("workspace.list").operation_id;

    let pool = ycoding_core::exec::CorePool::new(1).unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let wedge = pool.spawn_on_core(0, async move {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
    });
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut queued = Vec::new();
    while let Ok(handle) = pool.try_spawn_on_core(0, async {}) {
        queued.push(handle);
    }
    assert!(!queued.is_empty());
    ycoding_core::exec::CorePool::install_global(pool.clone());

    let refused = opening.request(list_operation, machine(), list()).await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &refused))
        .await;
    let Some(v5::frame::Body::Result(result)) = frame.body else {
        unreachable!();
    };
    let Some(v5::result::Outcome::Error(error)) = result.outcome else {
        panic!("a request the core queue cannot accept settles with a typed failure");
    };
    assert_eq!(error.type_name, v5::ConnectorError::full_name());
    let error: v5::ConnectorError = decode_strict(&error.payload).unwrap();
    assert_eq!(error.code, v5::ConnectorErrorCode::InternalError as i32);

    ycoding_core::exec::CorePool::clear_global();
    let _ = release_tx.send(());
    wedge.await.unwrap();
    drop(queued);
    pool.shutdown();

    let read = opening.request(list_operation, machine(), list()).await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &read))
        .await;
    assert!(matches!(
        frame.body,
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(_)),
            ..
        }))
    ));
    assert_eq!(relay.upgrades(), 1, "the relay connection stays open");
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn a_read_is_served_by_a_healthy_core_while_another_worker_is_blocked() {
    let _global = GLOBAL_POOL.lock().await;
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle("workspace.list", |_, _: v5::WorkspaceListRequest| async {
            Ok(v5::WorkspaceListResult {
                data: v5::WorkspaceListResultData { items: Vec::new() },
            })
        })
        .unwrap();
    let (_control, connector) = start(&relay, dispatcher).await;
    let opening = relay.opening().await;
    let list_operation = operation("workspace.list").operation_id;

    let pool = ycoding_core::exec::CorePool::new(2).unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let wedge = pool.spawn_on_core(0, async move {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
    });
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    compio::time::sleep(Duration::from_millis(350)).await;
    ycoding_core::exec::CorePool::install_global(pool.clone());

    for _ in 0..4 {
        let read = opening.request(list_operation, machine(), list()).await;
        let frame = relay
            .matching(opening.generation, |frame| settled(frame, &read))
            .await;
        assert!(matches!(
            frame.body,
            Some(v5::frame::Body::Result(v5::Result {
                outcome: Some(v5::result::Outcome::Success(_)),
                ..
            }))
        ));
    }

    ycoding_core::exec::CorePool::clear_global();
    let _ = release_tx.send(());
    wedge.await.unwrap();
    pool.shutdown();
    assert_eq!(relay.upgrades(), 1, "the relay connection stays open");
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}
