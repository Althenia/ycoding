mod connector_support;
mod remote_derived_support;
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
use support::{machine, operation};
use ycoding_core::remote::Device;
use ycoding_protocol::{OPERATIONS, connection::Budgets, decode_strict, limits, v5};
use ycoding_runtime::{
    Dispatcher, Environment, Identity, LocalAuth, Services, Subscriptions,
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
    let mut core = remote_derived_support::world().core.clone();
    core.remote = Some(control.clone());
    let environment = Arc::new(Environment {
        services: Services {
            identity: Identity {
                version: "9.9.9-test".into(),
                pid: std::process::id() as u64,
                source_epoch: "source-epoch-test".into(),
            },
            auth: LocalAuth::disabled(),
            cors: Vec::new(),
            budgets: Budgets::default(),
            core: Some(core),
        },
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
    let ordinary = limits::PENDING_REQUESTS as usize - 8;
    for _ in 1..ordinary {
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

    let missing = "ses_missing";
    for (name, payload) in [
        (
            "session.switchModel",
            v5::SessionSwitchModelRequest {
                params: v5::SessionSwitchModelRequestParams {
                    session_id: support::text(missing),
                },
                payload: v5::SessionSwitchModelRequestPayload {
                    model: v5::ModelRef {
                        provider_id: support::text("fixture"),
                        id: support::text("model"),
                        profile: None,
                        variant: Some(support::text("low")),
                    },
                },
            }
            .encode_to_vec(),
        ),
        (
            "session.interrupt",
            v5::SessionInterruptRequest {
                params: v5::SessionInterruptRequestParams {
                    signal_only: None,
                    session_id: support::text(missing),
                },
            }
            .encode_to_vec(),
        ),
    ] {
        let id = opening
            .request(
                operation(name).operation_id,
                support::session_scope(missing),
                payload,
            )
            .await;
        let frame = relay
            .matching(opening.generation, |frame| settled(frame, &id))
            .await;
        let Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Error(error)),
            ..
        })) = frame.body
        else {
            panic!("{name} bypassed placement authorization");
        };
        assert_eq!(
            error.type_name,
            v5::SessionNotFoundError::full_name(),
            "{name}"
        );
    }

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
    assert_eq!(calls.load(Ordering::Acquire), ordinary);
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

#[compio::test]
async fn critical_writes_succeed_on_authorized_session_before_ordinary_pressure_releases() {
    use ycoding_core::{
        resources::{attachment_store, tool_output_store},
        session::{compaction_policy, generate, runner, store::Service as SessionStore},
        tools::{policy::helper, registry::Registry},
        ycoding_schema::{DomainDecode, parse_json, permission, session},
    };

    let _global = GLOBAL_POOL.lock().await;
    let mut fixture = remote_derived_support::Fixture::new().await;
    remote_derived_support::settle_views().await;
    remote_derived_support::activate(&fixture.root).await;

    let root_id = session::Id::new(fixture.root.as_str()).unwrap();
    let world = remote_derived_support::world();
    let (_, root_location) = world.core.locations.session(&root_id).unwrap();
    let attachments =
        Arc::new(attachment_store::Store::new(fixture.path.join("attachments")).unwrap());
    let roots = ycoding_core::resources::config::Roots::development(&fixture.path).unwrap();
    let clock: Arc<dyn runner::Clock> = Arc::new(runner::WallClock);
    let executor = Arc::new(ycoding_core::ycoding_ai::route::Executor::new(
        ycoding_core::ycoding_ai::route::Executor::http_client().unwrap(),
    ));
    let runner = runner::Local::new(runner::Services {
        generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
        snapshots: None,
        configuration: None,
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: None,
        store: SessionStore::new(world.store.clone()),
        events: world.core.events.clone(),
        location: ycoding_core::ycoding_schema::location::Ref {
            directory: root_location.info.directory.clone(),
            workspace_id: None,
        },
        models: fixture.catalogs.models.clone(),
        agents: fixture.catalogs.agents.clone(),
        credentials: world.core.credentials.clone(),
        tools: Arc::new(Registry::new(
            Arc::new(tool_output_store::Store::new(&roots)),
            None,
            Default::default(),
            Arc::new(|left, right| left.cmp(right)),
        )),
        attachments: attachments.clone(),
        instructions: vec![],
        analysis: None,
        clock,
        executor: executor.clone(),
        compaction: compaction_policy::resolve(&[compaction_policy::Info {
            context_safety_margin_tokens: Some(64),
            ..Default::default()
        }]),
        guardrails: root_location.guardrails.clone(),
        helpers: helper::Settings::default(),
        claude: None,
        auth: None,
        skill_resolver: None,
    });
    let generate_models = Arc::new(helper::Models {
        standalone: None,
        models: fixture.catalogs.models.clone(),
        credentials: world.core.credentials.clone(),
        auth: Default::default(),
        claude: None,
        store: SessionStore::new(world.store.clone()),
        settings: helper::Settings::default(),
    });
    let generation = Arc::new(generate::Service {
        store: SessionStore::new(world.store.clone()),
        location: runner.location().clone(),
        agents: fixture.catalogs.agents.clone(),
        models: generate_models,
        executor,
        attachments,
        instructions: vec![],
        instruction_context: None,
        refresh: None,
        extensions: vec![],
    });
    fixture.catalogs.session = Some(ycoding_runtime::SessionServices {
        runner,
        generate: generation,
        destination: None,
    });

    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let ordinary_calls = Arc::new(AtomicUsize::new(0));
    let ordinary_entered = Arc::new(WaitQueue::new());
    let (ordinary_release, ordinary_released) = watch::channel(false);
    let intent_entered = Arc::new(WaitQueue::new());
    let (intent_release, intent_released) = watch::channel(false);

    let mut dispatcher = ycoding_runtime::standard().unwrap();
    let ord_count = ordinary_calls.clone();
    let ord_started = ordinary_entered.clone();
    dispatcher
        .replace("keepAwake.set", move |_, _: v5::KeepAwakeSetRequest| {
            let count = ord_count.clone();
            let started = ord_started.clone();
            let mut released = ordinary_released.clone();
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
    let int_started = intent_entered.clone();
    dispatcher
        .replace(
            "session.switchAgent",
            move |_, _: v5::SessionSwitchAgentRequest| {
                let started = int_started.clone();
                let mut released = intent_released.clone();
                async move {
                    started.wake();
                    let _ = released.wait_for(|value| *value).await;
                    Ok(v5::SessionSwitchAgentResult { data: v5::Empty {} })
                }
            },
        )
        .unwrap();

    let control = Control::load(
        Arc::new(Saved(Arc::new(AtomicBool::new(false)))),
        Device::new(&fixture.path.join("device")).unwrap(),
    )
    .await;
    let mut settings = Settings::new(Arc::new(Access(relay.origin())));
    settings.reconnect_initial = Duration::from_millis(30);
    settings.reconnect_max = Duration::from_millis(100);
    settings.read_bound = Duration::from_millis(500);

    let environment = fixture.environment(true);
    let root_id = session::Id::new(fixture.root.as_str()).unwrap();
    let (_, location_services) = environment
        .services
        .core
        .as_ref()
        .unwrap()
        .locations
        .session_async(&root_id)
        .await
        .unwrap();
    let permission_wait_1 = location_services
        .permissions
        .ask(
            permission::Request::decode(
                &parse_json(&format!(
                    r#"{{"id":"per_remote_cap_1","sessionID":"{}","action":"read","resources":["a"]}}"#,
                    fixture.root
                ))
                .unwrap(),
            )
            .unwrap(),
            Some("build".into()),
        )
        .unwrap()
        .wait
        .unwrap();
    let permission_wait_2 = location_services
        .permissions
        .ask(
            permission::Request::decode(
                &parse_json(&format!(
                    r#"{{"id":"per_remote_cap_2","sessionID":"{}","action":"read","resources":["b"]}}"#,
                    fixture.root
                ))
                .unwrap(),
            )
            .unwrap(),
            Some("build".into()),
        )
        .unwrap()
        .wait
        .unwrap();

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
    let opening = relay.opening().await;

    let keep_awake = operation("keepAwake.set").operation_id;
    let keep_awake_payload = v5::KeepAwakeSetRequest {
        payload: v5::KeepAwakeSetRequestPayload { enabled: true },
    }
    .encode_to_vec();
    let running = opening
        .request(keep_awake, machine(), keep_awake_payload.clone())
        .await;
    ycoding_core::exec::timeout(connector_support::WAIT, ordinary_entered.wait())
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
    let ordinary = limits::PENDING_REQUESTS as usize - 8;
    let mut held_ordinary = Vec::with_capacity(ordinary - 1);
    for _ in 1..ordinary {
        held_ordinary.push(
            opening
                .request(keep_awake, machine(), keep_awake_payload.clone())
                .await,
        );
    }

    let read_id = opening
        .request(operation("workspace.list").operation_id, machine(), list())
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &read_id))
        .await;
    assert!(matches!(
        frame.body,
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(_)),
            ..
        }))
    ));

    let refused_keep_awake = opening
        .request(keep_awake, machine(), keep_awake_payload.clone())
        .await;
    let frame = relay
        .matching(opening.generation, |frame| {
            settled(frame, &refused_keep_awake)
        })
        .await;
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Error(error)),
        ..
    })) = frame.body
    else {
        panic!("extra ordinary keepAwake.set must be refused when ordinary write slots are full");
    };
    assert!(
        operation("keepAwake.set")
            .error_types
            .contains(&error.type_name),
        "unexpected keepAwake.set refusal type: {}",
        error.type_name
    );

    let pin_child_payload = v5::SessionPinRequest {
        params: v5::SessionPinRequestParams {
            session_id: support::text(&fixture.child),
        },
    }
    .encode_to_vec();
    let refused_pin = opening
        .request(
            operation("session.pin").operation_id,
            support::session_scope(&fixture.child),
            pin_child_payload.clone(),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &refused_pin))
        .await;
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Error(error)),
        ..
    })) = frame.body
    else {
        panic!("ordinary session.pin must be refused when ordinary write slots are full");
    };
    assert!(
        operation("session.pin")
            .error_types
            .contains(&error.type_name),
        "unexpected session.pin refusal type: {}",
        error.type_name
    );

    let count_durable_events = |session_id: &str, event_type: &str| -> usize {
        use std::ops::Bound;
        use ycoding_core::ycoding_store::{
            IndexOrder, IndexQuery, KeyPart, session::EventTable, tuple_key,
        };
        let session_key = ycoding_core::ycoding_schema::LosslessString::from(session_id);
        let type_key = ycoding_core::ycoding_schema::LosslessString::from(event_type);
        let prefix = tuple_key(&[KeyPart::String(&session_key), KeyPart::String(&type_key)]);
        world
            .store
            .snapshot()
            .unwrap()
            .index_range::<EventTable>(
                "event_aggregate_type_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 64,
                },
            )
            .unwrap()
            .len()
    };
    async fn read_session(
        opening: &connector_support::Opening,
        relay: &mut Relay,
        session_id: &str,
    ) -> v5::SessionGetResult {
        let req_id = opening
            .request(
                operation("session.get").operation_id,
                support::session_scope(session_id),
                v5::SessionGetRequest {
                    params: v5::SessionGetRequestParams {
                        session_id: support::text(session_id),
                    },
                }
                .encode_to_vec(),
            )
            .await;
        let frame = relay
            .matching(opening.generation, |frame| settled(frame, &req_id))
            .await;
        match frame.body {
            Some(v5::frame::Body::Result(v5::Result {
                outcome: Some(v5::result::Outcome::Success(payload)),
                ..
            })) => {
                assert_eq!(payload.type_name, v5::SessionGetResult::full_name());
                decode_strict::<v5::SessionGetResult>(&payload.payload).unwrap()
            }
            other => panic!("expected session.get success, got {other:?}"),
        }
    }
    async fn read_autonomy(
        opening: &connector_support::Opening,
        relay: &mut Relay,
        session_id: &str,
    ) -> v5::SessionAutonomyGetResult {
        let req_id = opening
            .request(
                operation("session.autonomy.get").operation_id,
                support::session_scope(session_id),
                v5::SessionAutonomyGetRequest {
                    params: v5::SessionAutonomyGetRequestParams {
                        session_id: support::text(session_id),
                    },
                }
                .encode_to_vec(),
            )
            .await;
        let frame = relay
            .matching(opening.generation, |frame| settled(frame, &req_id))
            .await;
        match frame.body {
            Some(v5::frame::Body::Result(v5::Result {
                outcome: Some(v5::result::Outcome::Success(payload)),
                ..
            })) => {
                assert_eq!(payload.type_name, v5::SessionAutonomyGetResult::full_name());
                decode_strict::<v5::SessionAutonomyGetResult>(&payload.payload).unwrap()
            }
            other => panic!("expected session.autonomy.get success, got {other:?}"),
        }
    }
    async fn list_permissions(
        opening: &connector_support::Opening,
        relay: &mut Relay,
        session_id: &str,
    ) -> Vec<String> {
        let req_id = opening
            .request(
                operation("session.permission.list").operation_id,
                support::session_scope(session_id),
                v5::SessionPermissionListRequest {
                    params: v5::SessionPermissionListRequestParams {
                        session_id: support::text(session_id),
                    },
                }
                .encode_to_vec(),
            )
            .await;
        let frame = relay
            .matching(opening.generation, |frame| settled(frame, &req_id))
            .await;
        match frame.body {
            Some(v5::frame::Body::Result(v5::Result {
                outcome: Some(v5::result::Outcome::Success(payload)),
                ..
            })) => {
                assert_eq!(
                    payload.type_name,
                    v5::SessionPermissionListResult::full_name()
                );
                let decoded: v5::SessionPermissionListResult =
                    decode_strict(&payload.payload).unwrap();
                let mut ids: Vec<String> = decoded
                    .data
                    .items
                    .iter()
                    .map(|item| support::units(&item.id))
                    .collect();
                ids.sort();
                ids
            }
            other => panic!("expected session.permission.list success, got {other:?}"),
        }
    }

    assert_eq!(
        count_durable_events(&fixture.root, "session.model.selected.1"),
        0
    );
    assert_eq!(
        count_durable_events(&fixture.root, "session.autonomy.updated.1"),
        0
    );
    assert_eq!(
        list_permissions(&opening, &mut relay, &fixture.root).await,
        vec![
            "per_remote_cap_1".to_string(),
            "per_remote_cap_2".to_string(),
        ]
    );

    let switch_model_payload = |session_id: &str| {
        v5::SessionSwitchModelRequest {
            params: v5::SessionSwitchModelRequestParams {
                session_id: support::text(session_id),
            },
            payload: v5::SessionSwitchModelRequestPayload {
                model: v5::ModelRef {
                    provider_id: support::text("fixture"),
                    id: support::text("code"),
                    profile: None,
                    variant: Some(support::text("high")),
                },
            },
        }
        .encode_to_vec()
    };
    let switch_id = opening
        .request(
            operation("session.switchModel").operation_id,
            support::session_scope(&fixture.root),
            switch_model_payload(&fixture.root),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &switch_id))
        .await;
    match frame.body {
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(payload)),
            ..
        })) => assert_eq!(payload.type_name, v5::SessionSwitchModelResult::full_name()),
        other => panic!(
            "authorized session.switchModel must succeed before ordinary pressure releases: {other:?}"
        ),
    }
    let model_readback = read_session(&opening, &mut relay, &fixture.root).await;
    let committed_model = model_readback
        .data
        .model
        .as_ref()
        .expect("committed model must be visible via session.get under held pressure");
    assert_eq!(support::units(&committed_model.provider_id), "fixture");
    assert_eq!(support::units(&committed_model.id), "code");
    assert_eq!(
        committed_model.variant.as_ref().map(support::units),
        Some("high".to_string())
    );
    assert_eq!(
        count_durable_events(&fixture.root, "session.model.selected.1"),
        1
    );

    let autonomy_id = opening
        .request(
            operation("session.autonomy.set").operation_id,
            support::session_scope(&fixture.root),
            v5::SessionAutonomySetRequest {
                params: v5::SessionAutonomySetRequestParams {
                    session_id: support::text(&fixture.root),
                },
                payload: v5::SessionAutonomySet {
                    kind: Some(v5::session_autonomy_set::Kind::Value2(
                        v5::SessionAutonomySetValue2 {
                            permissions: 3,
                            guardrails: None,
                            answers: None,
                        },
                    )),
                },
            }
            .encode_to_vec(),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &autonomy_id))
        .await;
    match frame.body {
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(payload)),
            ..
        })) => {
            assert_eq!(payload.type_name, v5::SessionAutonomySetResult::full_name());
            let decoded: v5::SessionAutonomySetResult = decode_strict(&payload.payload).unwrap();
            assert_eq!(decoded.data.revision, Some(1));
            assert_eq!(
                (
                    decoded.data.permissions,
                    decoded.data.guardrails,
                    decoded.data.answers
                ),
                (3, 1, 1)
            );
        }
        other => panic!(
            "authorized session.autonomy.set must succeed before ordinary pressure releases: {other:?}"
        ),
    }
    let autonomy_readback_1 = read_autonomy(&opening, &mut relay, &fixture.root).await;
    assert_eq!(autonomy_readback_1.data.revision, Some(1));
    assert_eq!(
        (
            autonomy_readback_1.data.permissions,
            autonomy_readback_1.data.guardrails,
            autonomy_readback_1.data.answers
        ),
        (3, 1, 1)
    );
    assert_eq!(
        count_durable_events(&fixture.root, "session.autonomy.updated.1"),
        1
    );

    let autonomy_successor_id = opening
        .request(
            operation("session.autonomy.set").operation_id,
            support::session_scope(&fixture.root),
            v5::SessionAutonomySetRequest {
                params: v5::SessionAutonomySetRequestParams {
                    session_id: support::text(&fixture.root),
                },
                payload: v5::SessionAutonomySet {
                    kind: Some(v5::session_autonomy_set::Kind::Value7(
                        v5::SessionAutonomySetValue7 {
                            permissions: None,
                            guardrails: 3,
                            answers: None,
                        },
                    )),
                },
            }
            .encode_to_vec(),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| {
            settled(frame, &autonomy_successor_id)
        })
        .await;
    match frame.body {
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(payload)),
            ..
        })) => {
            assert_eq!(payload.type_name, v5::SessionAutonomySetResult::full_name());
            let decoded: v5::SessionAutonomySetResult = decode_strict(&payload.payload).unwrap();
            assert_eq!(decoded.data.revision, Some(2));
            assert_eq!(
                (
                    decoded.data.permissions,
                    decoded.data.guardrails,
                    decoded.data.answers
                ),
                (3, 3, 1)
            );
        }
        other => panic!(
            "causal successor session.autonomy.set must succeed before ordinary pressure releases: {other:?}"
        ),
    }
    let autonomy_readback_2 = read_autonomy(&opening, &mut relay, &fixture.root).await;
    assert_eq!(autonomy_readback_2.data.revision, Some(2));
    assert_eq!(
        (
            autonomy_readback_2.data.permissions,
            autonomy_readback_2.data.guardrails,
            autonomy_readback_2.data.answers
        ),
        (3, 3, 1)
    );
    assert_eq!(
        count_durable_events(&fixture.root, "session.autonomy.updated.1"),
        2
    );

    let perm_reply_1_payload = v5::SessionPermissionReplyRequest {
        params: v5::SessionPermissionReplyRequestParams {
            session_id: support::text(&fixture.root),
            request_id: support::text("per_remote_cap_1"),
        },
        payload: v5::SessionPermissionReplyRequestPayload {
            reply: v5::PermissionReply::Once as i32,
            message: None,
        },
    }
    .encode_to_vec();
    let perm_reply_1 = opening
        .request(
            operation("session.permission.reply").operation_id,
            support::session_scope(&fixture.root),
            perm_reply_1_payload.clone(),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &perm_reply_1))
        .await;
    match frame.body {
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(payload)),
            ..
        })) => assert_eq!(
            payload.type_name,
            v5::SessionPermissionReplyResult::full_name()
        ),
        other => panic!(
            "authorized session.permission.reply must succeed before ordinary pressure releases: {other:?}"
        ),
    }
    assert!(
        ycoding_core::exec::timeout(connector_support::WAIT, permission_wait_1)
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        list_permissions(&opening, &mut relay, &fixture.root).await,
        vec!["per_remote_cap_2".to_string()]
    );
    let duplicate_perm_reply_1 = opening
        .request(
            operation("session.permission.reply").operation_id,
            support::session_scope(&fixture.root),
            perm_reply_1_payload,
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| {
            settled(frame, &duplicate_perm_reply_1)
        })
        .await;
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Error(error)),
        ..
    })) = frame.body
    else {
        panic!("duplicate session.permission.reply must be rejected as already settled");
    };
    assert_eq!(error.type_name, v5::PermissionNotFoundError::full_name());

    let interrupt_payload = |session_id: &str| {
        v5::SessionInterruptRequest {
            params: v5::SessionInterruptRequestParams {
                signal_only: None,
                session_id: support::text(session_id),
            },
        }
        .encode_to_vec()
    };
    let interrupt_id = opening
        .request(
            operation("session.interrupt").operation_id,
            support::session_scope(&fixture.root),
            interrupt_payload(&fixture.root),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &interrupt_id))
        .await;
    match frame.body {
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(payload)),
            ..
        })) => assert_eq!(payload.type_name, v5::SessionInterruptResult::full_name()),
        other => panic!(
            "authorized session.interrupt must succeed before ordinary pressure releases: {other:?}"
        ),
    }

    let missing = "ses_missing";
    for (name, payload) in [
        ("session.switchModel", switch_model_payload(missing)),
        ("session.interrupt", interrupt_payload(missing)),
        (
            "session.permission.reply",
            v5::SessionPermissionReplyRequest {
                params: v5::SessionPermissionReplyRequestParams {
                    session_id: support::text(missing),
                    request_id: support::text("per_missing"),
                },
                payload: v5::SessionPermissionReplyRequestPayload {
                    reply: v5::PermissionReply::Once as i32,
                    message: None,
                },
            }
            .encode_to_vec(),
        ),
    ] {
        let id = opening
            .request(
                operation(name).operation_id,
                support::session_scope(missing),
                payload,
            )
            .await;
        let frame = relay
            .matching(opening.generation, |frame| settled(frame, &id))
            .await;
        let Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Error(error)),
            ..
        })) = frame.body
        else {
            panic!("{name} bypassed missing-session authorization under saturation");
        };
        assert_eq!(
            error.type_name,
            v5::SessionNotFoundError::full_name(),
            "{name}"
        );
    }

    let child_switch = opening
        .request(
            operation("session.switchModel").operation_id,
            support::session_scope(&fixture.child),
            switch_model_payload(&fixture.child),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &child_switch))
        .await;
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Error(error)),
        ..
    })) = frame.body
    else {
        panic!("managed subagent session.switchModel bypassed remote authorization");
    };
    assert!(
        operation("session.switchModel")
            .error_types
            .contains(&error.type_name),
        "unexpected managed-subagent refusal type: {}",
        error.type_name
    );

    let switch_agent_payload = v5::SessionSwitchAgentRequest {
        params: v5::SessionSwitchAgentRequestParams {
            session_id: support::text(&fixture.other),
        },
        payload: v5::SessionSwitchAgentRequestPayload {
            agent: support::text("build"),
        },
    }
    .encode_to_vec();
    let mut held_intent = Vec::with_capacity(4);
    for _ in 0..4 {
        held_intent.push(
            opening
                .request(
                    operation("session.switchAgent").operation_id,
                    support::session_scope(&fixture.other),
                    switch_agent_payload.clone(),
                )
                .await,
        );
    }
    ycoding_core::exec::timeout(connector_support::WAIT, intent_entered.wait())
        .await
        .unwrap()
        .unwrap();

    let refused_intent = opening
        .request(
            operation("session.switchModel").operation_id,
            support::session_scope(&fixture.root),
            switch_model_payload(&fixture.root),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &refused_intent))
        .await;
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Error(error)),
        ..
    })) = frame.body
    else {
        panic!("5th intent mutation must be refused when ordinary + intent slots are saturated");
    };
    assert!(
        operation("session.switchModel")
            .error_types
            .contains(&error.type_name),
        "unexpected intent refusal type: {}",
        error.type_name
    );

    let refused_autonomy_intent = opening
        .request(
            operation("session.autonomy.set").operation_id,
            support::session_scope(&fixture.root),
            v5::SessionAutonomySetRequest {
                params: v5::SessionAutonomySetRequestParams {
                    session_id: support::text(&fixture.root),
                },
                payload: v5::SessionAutonomySet {
                    kind: Some(v5::session_autonomy_set::Kind::Value8(
                        v5::SessionAutonomySetValue8 {
                            permissions: None,
                            guardrails: None,
                            answers: 3,
                        },
                    )),
                },
            }
            .encode_to_vec(),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| {
            settled(frame, &refused_autonomy_intent)
        })
        .await;
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Error(error)),
        ..
    })) = frame.body
    else {
        panic!("5th autonomy intent must be refused when ordinary + intent slots are saturated");
    };
    assert!(
        operation("session.autonomy.set")
            .error_types
            .contains(&error.type_name),
        "unexpected autonomy intent refusal type: {}",
        error.type_name
    );
    assert_eq!(
        count_durable_events(&fixture.root, "session.model.selected.1"),
        1
    );
    assert_eq!(
        count_durable_events(&fixture.root, "session.autonomy.updated.1"),
        2
    );

    let perm_reply_2_payload = v5::SessionPermissionReplyRequest {
        params: v5::SessionPermissionReplyRequestParams {
            session_id: support::text(&fixture.root),
            request_id: support::text("per_remote_cap_2"),
        },
        payload: v5::SessionPermissionReplyRequestPayload {
            reply: v5::PermissionReply::Once as i32,
            message: None,
        },
    }
    .encode_to_vec();
    let perm_reply_2 = opening
        .request(
            operation("session.permission.reply").operation_id,
            support::session_scope(&fixture.root),
            perm_reply_2_payload.clone(),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &perm_reply_2))
        .await;
    match frame.body {
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(payload)),
            ..
        })) => assert_eq!(
            payload.type_name,
            v5::SessionPermissionReplyResult::full_name()
        ),
        other => panic!(
            "authorized session.permission.reply must succeed even while ordinary + intent are saturated: {other:?}"
        ),
    }
    assert!(
        ycoding_core::exec::timeout(connector_support::WAIT, permission_wait_2)
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        list_permissions(&opening, &mut relay, &fixture.root)
            .await
            .is_empty()
    );
    let duplicate_perm_reply_2 = opening
        .request(
            operation("session.permission.reply").operation_id,
            support::session_scope(&fixture.root),
            perm_reply_2_payload,
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| {
            settled(frame, &duplicate_perm_reply_2)
        })
        .await;
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Error(error)),
        ..
    })) = frame.body
    else {
        panic!("duplicate per_remote_cap_2 reply must be rejected as already settled");
    };
    assert_eq!(error.type_name, v5::PermissionNotFoundError::full_name());

    let interrupt_under_intent = opening
        .request(
            operation("session.interrupt").operation_id,
            support::session_scope(&fixture.root),
            interrupt_payload(&fixture.root),
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| {
            settled(frame, &interrupt_under_intent)
        })
        .await;
    match frame.body {
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(payload)),
            ..
        })) => assert_eq!(payload.type_name, v5::SessionInterruptResult::full_name()),
        other => panic!(
            "authorized session.interrupt must succeed even while ordinary + intent are saturated: {other:?}"
        ),
    }

    let _ = intent_release.send_replace(true);
    for id in &held_intent {
        let frame = relay
            .matching(opening.generation, |frame| settled(frame, id))
            .await;
        assert!(matches!(
            frame.body,
            Some(v5::frame::Body::Result(v5::Result {
                outcome: Some(v5::result::Outcome::Success(_)),
                ..
            }))
        ));
    }
    let _ = ordinary_release.send_replace(true);
    for id in &held_ordinary {
        let frame = relay
            .matching(opening.generation, |frame| settled(frame, id))
            .await;
        assert!(matches!(
            frame.body,
            Some(v5::frame::Body::Result(v5::Result {
                outcome: Some(v5::result::Outcome::Success(_)),
                ..
            }))
        ));
    }

    let pin_after = opening
        .request(
            operation("session.pin").operation_id,
            support::session_scope(&fixture.child),
            pin_child_payload,
        )
        .await;
    let frame = relay
        .matching(opening.generation, |frame| settled(frame, &pin_after))
        .await;
    match frame.body {
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(payload)),
            ..
        })) => assert_eq!(payload.type_name, v5::SessionPinResult::full_name()),
        other => panic!("ordinary session.pin must succeed after pressure releases: {other:?}"),
    }

    let session_after = read_session(&opening, &mut relay, &fixture.root).await;
    let model_after = session_after
        .data
        .model
        .as_ref()
        .expect("committed model must persist after pressure releases");
    assert_eq!(support::units(&model_after.provider_id), "fixture");
    assert_eq!(support::units(&model_after.id), "code");
    assert_eq!(
        model_after.variant.as_ref().map(support::units),
        Some("high".to_string())
    );
    let autonomy_after = read_autonomy(&opening, &mut relay, &fixture.root).await;
    assert_eq!(autonomy_after.data.revision, Some(2));
    assert_eq!(
        (
            autonomy_after.data.permissions,
            autonomy_after.data.guardrails,
            autonomy_after.data.answers
        ),
        (3, 3, 1)
    );
    assert!(
        list_permissions(&opening, &mut relay, &fixture.root)
            .await
            .is_empty()
    );
    assert_eq!(
        count_durable_events(&fixture.root, "session.model.selected.1"),
        1
    );
    assert_eq!(
        count_durable_events(&fixture.root, "session.autonomy.updated.1"),
        2
    );

    assert_eq!(relay.upgrades(), 1, "the relay connection stays open");
    assert_eq!(ordinary_calls.load(Ordering::Acquire), ordinary);
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
    fixture.close().await;
}
