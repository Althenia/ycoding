mod connector_support;
#[path = "support/fresh_process.rs"]
mod fresh_process;
#[path = "support/production_owner.rs"]
mod production_owner;

use connector_support::{Opening, Relay, WAIT};
use prost::Message;
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use ycoding_core::{
    resources::{catalog::models_dev, config, model::quota},
    ycoding_schema::{DomainDecode, location, parse_json, usage_dashboard},
    ycoding_store::{Metadata, Options, Store, native},
};
use ycoding_protocol::{OPERATIONS, connection::Budgets, encode_lossless, v5};
use ycoding_runtime::{
    Boxed, Core, Environment, Identity, LocalAuth, Production, Services, Subscriptions,
    connector::{Connector, Credential, Credentials, Enrolled, Error, Settings, State},
};

struct Access(String);

impl Credentials for Access {
    fn enrolled(&self) -> Boxed<Result<Enrolled, Error>> {
        let enrolled = Enrolled::new(&self.0, "device-a".into());
        Box::pin(async move { enrolled })
    }

    fn access(&self) -> Boxed<Result<Credential, Error>> {
        let origin = self.0.clone();
        Box::pin(async move {
            Ok(Credential::new(
                "stand-in-token".into(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64
                    + 60_000,
                origin,
                "device-a".into(),
            ))
        })
    }
}

fn inventory(frame: &v5::Frame) -> bool {
    matches!(&frame.body, Some(v5::frame::Body::Control(control)) if matches!(control.kind, Some(v5::control::Kind::InventoryInvalidated(_))))
}

#[test]
fn settled_custom_usage_reports_do_not_push_inventory_invalidation() {
    if fresh_process::run_in_fresh_process(
        "settled_custom_usage_reports_do_not_push_inventory_invalidation",
    ) {
        return;
    }
    production_owner::run(|host| {
        Box::pin(async move {
            let root = std::env::temp_dir()
                .join(format!("ycoding-custom-report-push-{}", std::process::id()));
            let roots = config::Roots::development(&root).unwrap();
            let directory = root.join("project");
            std::fs::create_dir_all(&directory).unwrap();
            let store = host.retain(
                Store::initialize(
                    root.join("store.redb"),
                    Options::core(),
                    native::catalog(native::DatabaseKind::Core),
                    Metadata::new([88; 16], 1),
                )
                .unwrap(),
                Some(&root),
            );
            let analytics_client = store.clone();
            let mut core = Core::production(
                &host.owner,
                store,
                Production {
                    analytics: roots.data.join("analytics"),
                    catalog: models_dev::Options {
                        source: "https://models.dev".into(),
                        cache: roots.cache.join("models.json"),
                        file: None,
                        bundled: Some(parse_json("{}").unwrap()),
                        fetch: false,
                        user_agent: "ycoding-test".into(),
                    },
                    configuration: config::LoadOptions {
                        directory: directory.clone(),
                        roots,
                        project: true,
                        file: None,
                        content: None,
                        env: Default::default(),
                    },
                    steer: None,
                    ripgrep: "rg".into(),
                    meeting: false,
                },
            )
            .await
            .unwrap();
            let location = core
                .locations
                .location(&directory.to_str().unwrap().into(), None)
                .unwrap();
            let reference = location::Ref {
                directory: location.info.directory.clone(),
                workspace_id: None,
            };
            core.platform_default_location = Some(reference.clone());
            let dashboard = core.usage_dashboard.as_ref().unwrap();
            let input = usage_dashboard::Input::decode(&parse_json("{}").unwrap()).unwrap();
            ycoding_core::exec::timeout(WAIT, async {
                while !core.sessions.views_current().unwrap()
                    || !matches!(
                        dashboard.read(usage_dashboard::Quota::Preparing, &input),
                        usage_dashboard::Info::Ready(_)
                    )
                {
                    ycoding_core::exec::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("accounting must be ready before connecting");
            let quota = core.provider_usage.as_ref().unwrap()(&location.info).unwrap();
            let revision = match dashboard.read(usage_dashboard::Quota::Preparing, &input) {
                usage_dashboard::Info::Ready(ready) => {
                    encode_lossless(&ready.revision.code_units().collect::<Vec<_>>())
                }
                state => panic!("expected ready accounting: {state:?}"),
            };
            let visible =
                |failed: bool| match quota.quota.read_prepared(&reference, quota.generation) {
                    Ok(Some(value)) if !failed => {
                        value.accounting_revision.as_ref().is_some_and(|current| {
                            encode_lossless(&current.code_units().collect::<Vec<_>>()) == revision
                        })
                    }
                    Err(quota::Error::Storage) if failed => true,
                    _ => false,
                };
            ycoding_core::exec::timeout(WAIT, async {
                while !visible(false) {
                    ycoding_core::exec::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("loaded location quota must publish proactively before connecting");
            let handle = analytics_client.analytics().unwrap();
            let accounting = handle.usage_data().unwrap().expect("usage data must exist");
            let mut relay = Relay::start(5, false, Budgets::default()).await;
            let control = core.remote.clone().unwrap();
            let connector = Connector::start(
                control.clone(),
                Settings::new(Arc::new(Access(relay.origin()))),
                Arc::new(Environment {
                    services: Services {
                        identity: Identity {
                            version: "9.9.9-test".into(),
                            pid: std::process::id().into(),
                            source_epoch: "custom-report-push-test".into(),
                        },
                        auth: LocalAuth::disabled(),
                        cors: Vec::new(),
                        budgets: Budgets::default(),
                        core: Some(core.clone()),
                    },
                    urls: Vec::new(),
                    subscriptions: Subscriptions::default(),
                    uploads: Default::default(),
                }),
                Arc::new(ycoding_runtime::standard().unwrap()),
            )
            .unwrap();
            control.set(true).await.unwrap();
            let opening = relay.opening().await;
            let generation = opening.generation;
            relay.matching(generation, inventory).await;

            // Drain any initial quiet window before enqueuing custom presentations.
            assert!(
                ycoding_core::exec::timeout(
                    Duration::from_millis(1_200),
                    relay.matching(generation, inventory),
                )
                .await
                .is_err(),
                "idle connected session must not push another inventory invalidation"
            );

            // 1. Ready custom report (summary: None) settles;
            //    must NOT push InventoryInvalidated.
            let custom_key = "custom-sheet-report";
            let custom_revision = accounting.revision.clone();
            let custom_as_of = accounting.as_of;
            handle
                .presentation(custom_key.into(), false, move || {
                    Ok(ycoding_core::ycoding_store::analytics::UsagePresentation {
                        summary: None,
                        reports: vec![],
                        revision: custom_revision.clone(),
                        as_of: custom_as_of,
                        price_refs: vec![],
                    })
                })
                .unwrap();
            ycoding_core::exec::timeout(WAIT, async {
                while handle.read_presentation(custom_key).unwrap().is_none() {
                    ycoding_core::exec::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("ready custom usage report must settle");
            assert!(
                ycoding_core::exec::timeout(
                    Duration::from_millis(1_200),
                    relay.matching(generation, inventory),
                )
                .await
                .is_err(),
                "settled custom usage report must not push inventory invalidation to remote peers"
            );

            // 2. Failed custom report settles;
            //    must NOT push InventoryInvalidated.
            let failed_key = "failed-sheet-report";
            handle
                .presentation(failed_key.into(), false, || {
                    Err(ycoding_core::ycoding_store::Error::Rejected(
                        "synthetic sheet report failure",
                    ))
                })
                .unwrap();
            ycoding_core::exec::timeout(WAIT, async {
                while !matches!(
                    handle.read_presentation(failed_key),
                    Err(ycoding_core::ycoding_store::analytics::Error::Preparation)
                ) {
                    ycoding_core::exec::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("failed custom usage report must settle");
            assert!(
                ycoding_core::exec::timeout(
                    Duration::from_millis(1_200),
                    relay.matching(generation, inventory),
                )
                .await
                .is_err(),
                "failed custom usage report must not push inventory invalidation to remote peers"
            );

            // 3. Control: an explicit quota refresh publication still pushes InventoryInvalidated.
            let pushed = settlement(&mut relay, &opening, false, || visible(false)).await;
            let connected = control.status().state;
            connector.shutdown().await.unwrap();
            relay.shutdown().await;
            assert_eq!(connected, State::On);
            assert_eq!(
                pushed,
                (true, 1, 0),
                "control quota publication must still emit one inventory invalidation"
            );
        })
    });
}

#[test]
fn terminal_dashboard_quota_publications_push_inventory_invalidation() {
    production_owner::run(|host| {
        Box::pin(async move {
            let root =
                std::env::temp_dir().join(format!("ycoding-quota-push-{}", std::process::id()));
            let roots = config::Roots::development(&root).unwrap();
            let directory = root.join("project");
            std::fs::create_dir_all(&directory).unwrap();
            let store = host.retain(
                Store::initialize(
                    root.join("store.redb"),
                    Options::core(),
                    native::catalog(native::DatabaseKind::Core),
                    Metadata::new([87; 16], 1),
                )
                .unwrap(),
                Some(&root),
            );
            let mut core = Core::production(
                &host.owner,
                store,
                Production {
                    analytics: roots.data.join("analytics"),
                    catalog: models_dev::Options {
                        source: "https://models.dev".into(),
                        cache: roots.cache.join("models.json"),
                        file: None,
                        bundled: Some(parse_json("{}").unwrap()),
                        fetch: false,
                        user_agent: "ycoding-test".into(),
                    },
                    configuration: config::LoadOptions {
                        directory: directory.clone(),
                        roots,
                        project: true,
                        file: None,
                        content: None,
                        env: Default::default(),
                    },
                    steer: None,
                    ripgrep: "rg".into(),
                    meeting: false,
                },
            )
            .await
            .unwrap();
            let location = core
                .locations
                .location(&directory.to_str().unwrap().into(), None)
                .unwrap();
            let reference = location::Ref {
                directory: location.info.directory.clone(),
                workspace_id: None,
            };
            core.platform_default_location = Some(reference.clone());
            let dashboard = core.usage_dashboard.as_ref().unwrap();
            let input = usage_dashboard::Input::decode(&parse_json("{}").unwrap()).unwrap();
            ycoding_core::exec::timeout(WAIT, async {
                while !core.sessions.views_current().unwrap()
                    || !matches!(
                        dashboard.read(usage_dashboard::Quota::Preparing, &input),
                        usage_dashboard::Info::Ready(_)
                    )
                {
                    ycoding_core::exec::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("accounting must be ready before requesting quota");

            let quota = core.provider_usage.as_ref().unwrap()(&location.info).unwrap();
            let revision = match dashboard.read(usage_dashboard::Quota::Preparing, &input) {
                usage_dashboard::Info::Ready(ready) => {
                    encode_lossless(&ready.revision.code_units().collect::<Vec<_>>())
                }
                state => panic!("expected ready accounting: {state:?}"),
            };
            let visible =
                |failed: bool| match quota.quota.read_prepared(&reference, quota.generation) {
                    Ok(Some(value)) if !failed => {
                        value.accounting_revision.as_ref().is_some_and(|current| {
                            encode_lossless(&current.code_units().collect::<Vec<_>>()) == revision
                        })
                    }
                    Err(quota::Error::Storage) if failed => true,
                    _ => false,
                };
            ycoding_core::exec::timeout(WAIT, async {
                while !visible(false) {
                    ycoding_core::exec::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("loaded location quota must publish proactively before connecting");

            let mut relay = Relay::start(5, false, Budgets::default()).await;
            let control = core.remote.clone().unwrap();
            let connector = Connector::start(
                control.clone(),
                Settings::new(Arc::new(Access(relay.origin()))),
                Arc::new(Environment {
                    services: Services {
                        identity: Identity {
                            version: "9.9.9-test".into(),
                            pid: std::process::id().into(),
                            source_epoch: "quota-push-test".into(),
                        },
                        auth: LocalAuth::disabled(),
                        cors: Vec::new(),
                        budgets: Budgets::default(),
                        core: Some(core.clone()),
                    },
                    urls: Vec::new(),
                    subscriptions: Subscriptions::default(),
                    uploads: Default::default(),
                }),
                Arc::new(ycoding_runtime::standard().unwrap()),
            )
            .unwrap();
            control.set(true).await.unwrap();
            let opening = relay.opening().await;
            let generation = opening.generation;
            relay.matching(generation, inventory).await;
            let initial_cached = dashboard_request(&opening, false).await;
            let cached_frame = relay
                .matching(generation, |frame| {
                    assert!(
                        !inventory(frame),
                        "a read-only dashboard query must not push an invalidation"
                    );
                    matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == initial_cached)
                })
                .await;
            let Some(v5::frame::Body::Result(cached_result)) = cached_frame.body else {
                unreachable!()
            };
            assert!(
                matches!(
                    dashboard_quota(cached_result),
                    v5::usage_dashboard_quota::Kind::Value2(_)
                ),
                "proactively published quota must be immediately ready on refresh=false"
            );
            let ready = settlement(&mut relay, &opening, false, || visible(false)).await;
            let (burst, windows) = publication_burst(&mut relay, &opening, 40).await;
            core.credentials.shutdown().await.unwrap();
            let failed = settlement(&mut relay, &opening, true, || visible(true)).await;
            let connected = control.status().state;
            let upgrades = relay.upgrades();
            connector.shutdown().await.unwrap();
            relay.shutdown().await;
            assert_eq!(connected, State::On);
            assert_eq!(upgrades, 1, "the connector must not have reconnected");
            assert!(
                (1..=windows + 1).contains(&burst),
                "40 quota publications must reach the relay at most once per 250 ms: {burst} invalidations in {windows} windows"
            );
            assert_eq!(
                (ready, failed),
                ((true, 1, 0), (true, 1, 0)),
                "each settlement must be readable, emit one additional invalidation, and emit none before publication"
            );
        })
    });
}

async fn publication_burst(relay: &mut Relay, opening: &Opening, rounds: usize) -> (usize, usize) {
    let started = std::time::Instant::now();
    let pushed = std::cell::Cell::new(0);
    for _ in 0..rounds {
        let request = dashboard_request(opening, true).await;
        relay
            .matching(opening.generation, |frame| {
                pushed.set(pushed.get() + usize::from(inventory(frame)));
                matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == request)
            })
            .await;
    }
    while ycoding_core::exec::timeout(
        Duration::from_millis(600),
        relay.matching(opening.generation, inventory),
    )
    .await
    .is_ok()
    {
        pushed.set(pushed.get() + 1);
    }
    let windows = (started.elapsed().as_millis() as usize)
        .saturating_sub(600)
        .div_ceil(250);
    (pushed.get(), windows)
}

async fn dashboard_request(opening: &Opening, refresh: bool) -> String {
    let operation = OPERATIONS
        .iter()
        .find(|op| op.diagnostic_name == "usage.dashboard")
        .unwrap();
    opening
        .request(
            operation.operation_id,
            v5::Scope {
                target: Some(v5::scope::Target::Machine(v5::Empty {})),
            },
            v5::UsageDashboardRequest {
                payload: v5::UsageDashboardInput {
                    refresh: Some(refresh),
                    ..Default::default()
                },
            }
            .encode_to_vec(),
        )
        .await
}

fn dashboard_quota(result: v5::Result) -> v5::usage_dashboard_quota::Kind {
    let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
        panic!("dashboard request failed: {:?}", result.outcome)
    };
    let result = v5::UsageDashboardResult::decode(payload.payload.as_slice()).unwrap();
    let Some(v5::usage_dashboard_info::Kind::Value3(ready)) = result.data.kind else {
        panic!("dashboard accounting was not ready")
    };
    ready.quota.kind.unwrap()
}

async fn settlement(
    relay: &mut Relay,
    opening: &Opening,
    expect_failed: bool,
    quota_visible: impl Fn() -> bool,
) -> (bool, usize, usize) {
    use v5::usage_dashboard_quota::Kind;

    let request = dashboard_request(opening, true).await;
    let expected = |state| {
        matches!(
            (expect_failed, state),
            (false, Kind::Value2(_)) | (true, Kind::Value3(_))
        )
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut count = 0;
    let mut premature = 0;
    let mut initial = None;
    while let Ok(Ok(seen)) = ycoding_core::exec::timeout_at(deadline, relay.frames.recv()).await {
        if seen.generation != opening.generation {
            continue;
        }
        let frame = seen
            .frame
            .expect("connection closed before quota settlement");
        if inventory(&frame) {
            count += 1;
            premature += usize::from(!quota_visible());
        } else if let Some(v5::frame::Body::Result(result)) = frame.body
            && result.request_id == request
        {
            initial = Some(dashboard_quota(result));
        }
    }
    let initial = initial.expect("the initial dashboard response must arrive");
    assert!(matches!(initial, Kind::Value1(_)) || expected(initial));
    let visible = quota_visible();
    let request = dashboard_request(opening, false).await;
    let frame = relay.matching(opening.generation, |frame| {
        assert!(!inventory(frame), "a cached read must not push another invalidation");
        matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == request)
    }).await;
    let Some(v5::frame::Body::Result(result)) = frame.body else {
        unreachable!()
    };
    assert!(
        ycoding_core::exec::timeout(
            Duration::from_millis(500),
            relay.matching(opening.generation, inventory)
        )
        .await
        .is_err(),
        "a settled quota publication must not cause another push"
    );
    (
        visible && expected(dashboard_quota(result)),
        count,
        premature,
    )
}
