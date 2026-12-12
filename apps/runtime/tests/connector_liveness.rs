mod connector_support;
mod support;

use connector_support::Relay;
use maitake_sync::WaitQueue;
use prost::Message;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use support::{machine, operation, services};
use ycoding_core::{exec::CorePool, remote::Device};
use ycoding_protocol::{OPERATIONS, connection::Budgets, v5};
use ycoding_runtime::{
    Dispatcher, Environment, LocalAuth, Subscriptions,
    connector::{
        Connector, Control, Credential, Credentials, Enrolled, Error, Preference, Settings, State,
    },
};

/// How long the remote handler holds its thread with synchronous work, such as a cold Location boot.
const BLOCK: Duration = Duration::from_secs(3);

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
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64;
            Ok(Credential::new(
                "stand-in-token".into(),
                now + 60_000,
                origin,
                "device-a".into(),
            ))
        })
    }
}

/// Production installs a global `CorePool` before the connector starts; this target owns the process, so it
/// installs one too.
#[compio::test]
async fn blocking_remote_handler_work_never_stalls_the_relay_connection() {
    let pool = CorePool::new(4).unwrap();
    CorePool::install_global(pool.clone());
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let entered = Arc::new(WaitQueue::new());
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle("workspace.list", |_, _: v5::WorkspaceListRequest| async {
            Ok(v5::WorkspaceListResult {
                data: v5::WorkspaceListResultData { items: Vec::new() },
            })
        })
        .unwrap();
    let blocked = entered.clone();
    dispatcher
        .handle("keepAwake.set", move |_, _: v5::KeepAwakeSetRequest| {
            let blocked = blocked.clone();
            async move {
                blocked.wake();
                std::thread::sleep(BLOCK);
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
    let control = Control::load(
        Arc::new(Saved(Arc::new(AtomicBool::new(false)))),
        Device::new(&std::env::temp_dir().join("ycoding-connector-liveness-unenrolled")).unwrap(),
    )
    .await;
    let mut services = services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().remote = Some(control.clone());
    let environment = Arc::new(Environment {
        services,
        urls: Vec::new(),
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let connector = Connector::start(
        control.clone(),
        Settings::new(Arc::new(Access(relay.origin()))),
        environment,
        Arc::new(dispatcher),
    )
    .unwrap();
    control.set(true).await.unwrap();
    let opening = relay.opening().await;
    ycoding_core::exec::timeout(
        connector_support::WAIT,
        control
            .observe()
            .wait_for(|(_, value)| value.state == State::On),
    )
    .await
    .unwrap()
    .unwrap();

    let slow = opening
        .request(
            operation("keepAwake.set").operation_id,
            machine(),
            v5::KeepAwakeSetRequest {
                payload: v5::KeepAwakeSetRequestPayload { enabled: true },
            }
            .encode_to_vec(),
        )
        .await;
    ycoding_core::exec::timeout(connector_support::WAIT, entered.wait())
        .await
        .unwrap()
        .unwrap();
    let sent = Instant::now();
    let fast = opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
    relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == fast)).await;
    let latency = sent.elapsed();
    eprintln!("independent_read_latency_ms={}", latency.as_millis());
    assert!(
        latency < BLOCK / 3,
        "an independent read waited {latency:?} behind blocking handler work on the connector thread"
    );
    relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == slow)).await;

    connector.shutdown().await.unwrap();
    relay.shutdown().await;
    CorePool::clear_global();
    pool.shutdown();
}
