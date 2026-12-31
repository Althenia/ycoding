#[path = "../../core/tests/report_support/prepared.rs"]
mod prepared_support;
#[allow(dead_code)]
#[path = "../../core/tests/quota_support/mod.rs"]
mod quota_support;
mod support;

use prost::Message;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use support::{machine, operation, services, world};
use ycoding_core::{
    usage_dashboard, usage_view,
    ycoding_schema::DomainDecode,
    ycoding_store::{Metadata, Options, Store, native},
};
use ycoding_protocol::{
    domain_json::{self, Domain},
    v5,
};
use ycoding_runtime::{Environment, LocalAuth, Settled, Staging, Subscriptions, standard};

static WORLD_USAGE: async_lock::Mutex<()> = async_lock::Mutex::new(());

#[compio::test]
async fn web_dashboard_local_and_utc_reports_prepare_from_synthetic_usage() {
    let _world = WORLD_USAGE.lock().await;
    fn domain(value: &ycoding_core::ycoding_schema::JsonValue) -> Domain {
        use ycoding_core::ycoding_schema::JsonValue;
        match value {
            JsonValue::Null => Domain::Null,
            JsonValue::Bool(value) => Domain::Bool(*value),
            JsonValue::Number(value) => Domain::Number(*value),
            JsonValue::String(value) => Domain::Text(value.code_units().collect()),
            JsonValue::Array(values) => Domain::List(values.iter().map(domain).collect()),
            JsonValue::Object(values) => Domain::Object(
                values
                    .iter()
                    .map(|(key, value)| (key.code_units().collect(), domain(value)))
                    .collect(),
            ),
        }
    }
    let store = world().store.clone();
    store
        .submit(|tx| {
            use ycoding_core::ycoding_schema::parse_json;
            use ycoding_core::ycoding_store::{
                resources::{UsageAnalyticsRequest, UsageAnalyticsRequestTable},
                session::Document,
            };
            UsageAnalyticsRequestTable::insert(
                tx,
                &UsageAnalyticsRequest {
                    id: "prq_web_dashboard".into(),
                    session_id: "ses_rich".into(),
                    project_id: "prj_one".into(),
                    directory: "/project".into(),
                    workspace_id: None,
                    session_updated: 1_789_000_000_000,
                    agent: "build".into(),
                    source: "step".into(),
                    model: Document::new(
                        parse_json(r#"{"providerID":"fixture","id":"sample"}"#).unwrap(),
                    )?,
                    usage_anchor: None,
                    task_path: Document::new(parse_json("[]").unwrap())?,
                    request: 1,
                    attempts: 1,
                    continuation: "full".into(),
                    invalidation: "first-request".into(),
                    prompt_cache_key: "samplekey".into(),
                    usage_reported: Some(1),
                    cache_read_reported: Some(1),
                    cache_write_reported: None,
                    tokens: Document::new(
                        parse_json(
                            r#"{"input":5,"output":2,"reasoning":0,"cache":{"read":3,"write":0}}"#,
                        )
                        .unwrap(),
                    )?,
                    cost: Some(0.25),
                    timing: None,
                    time_created: 1_789_000_000_000,
                    outcome: Some("completed".into()),
                },
            )?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    while ycoding_core::ycoding_store::usage_cells::consume(&store)
        .unwrap()
        .position
        .behind()
        > 0
    {}
    let views = usage_view::Service::new(
        ycoding_core::session::store::Service::new(store.clone()),
        None,
    );
    prepared_support::publish(&store, &views);
    let mut configured = services(LocalAuth::disabled(), true);
    let core = configured.core.as_mut().unwrap();
    let location = ycoding_core::ycoding_schema::location::Ref::decode(
        &ycoding_core::ycoding_schema::parse_json(r#"{"directory":"/project"}"#).unwrap(),
    )
    .unwrap();
    core.locations
        .location(location.directory.as_lossless(), None)
        .unwrap();
    core.platform_default_location = Some(location);
    core.provider_usage = Some(Arc::new(|_| Err("Synthetic quota failure".into())));
    let isolated = Arc::new(AtomicUsize::new(0));
    let observed = isolated.clone();
    core.usage_dashboard = Some(usage_dashboard::Service::new(
        views,
        core.generation.clone(),
        Arc::new(move || {
            if std::thread::current()
                .name()
                .is_some_and(|name| name.starts_with("ycoding-read-blocking-"))
            {
                observed.fetch_add(1, Ordering::Relaxed);
            }
            (1_790_000_000_000, 0)
        }),
    ));
    let environment = Arc::new(Environment {
        services: configured,
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Staging::default(),
    });
    let descriptor = operation("usage.dashboard");
    let dispatcher = standard().unwrap();
    for zone in [Some("Asia/Bangkok"), None] {
        let (from, to, month) = if zone.is_some() {
            (
                1_787_331_600_000_i64,
                1_789_923_600_000_i64,
                1_788_195_600_000_i64,
            )
        } else {
            (
                1_787_356_800_000_i64,
                1_789_948_800_000_i64,
                1_788_220_800_000_i64,
            )
        };
        let tz = zone.map_or(String::new(), |zone| format!(r#", "timeZone":"{zone}""#));
        let input = format!(
            r#"{{"refresh":true,"daily":{{"group":"day","from":{from},"to":{to}{tz},"limit":30,"sort":"key","order":"asc"}},"monthly":{{"group":"model","from":{month},"to":{to}{tz},"limit":200,"sort":"cost","order":"desc"}},"breakdown":{{"group":"model","from":{from},"to":{to}{tz},"offset":0,"limit":25,"sort":"cost","order":"desc"}}}}"#
        );
        let parsed = ycoding_core::ycoding_schema::parse_json(&input).unwrap();
        let request =
            ycoding_core::ycoding_schema::usage_dashboard::Input::decode(&parsed).unwrap();
        let dashboard = environment
            .services
            .core
            .as_ref()
            .unwrap()
            .usage_dashboard
            .as_ref()
            .unwrap();
        let first = dashboard.read(
            ycoding_core::ycoding_schema::usage_dashboard::Quota::Preparing,
            &request,
        );
        let ycoding_core::ycoding_schema::usage_dashboard::Info::Ready(partial) = first else {
            panic!("cold optional reports hid the seeded summary: {first:?}");
        };
        assert_eq!(partial.summary.logical.get(), 1);
        assert!(partial.breakdown.is_none());
        store
            .analytics()
            .unwrap()
            .prepare_presentations()
            .expect("presentation preparation");
        for refresh in [true, false] {
            let parsed = ycoding_core::ycoding_schema::parse_json(
                &input.replace("\"refresh\":true", &format!("\"refresh\":{refresh}")),
            )
            .unwrap();
            let payload = domain_json::encode(
                &descriptor.request_type,
                &Domain::Object(vec![("payload".encode_utf16().collect(), domain(&parsed))]),
                65536,
            )
            .unwrap();
            let Settled::Result(result) = dispatcher
                .invoke(
                    environment.clone(),
                    "usage-test".into(),
                    v5::Request {
                        request_id: format!("usage-{zone:?}-{refresh}"),
                        operation_id: descriptor.operation_id,
                        scope: machine(),
                        payload,
                    },
                )
                .await
                .unwrap()
            else {
                panic!("inline result expected")
            };
            let Some(v5::result::Outcome::Success(success)) = result.outcome else {
                panic!("wire request failed")
            };
            let result = v5::UsageDashboardResult::decode(success.payload.as_slice()).unwrap();
            let Some(v5::usage_dashboard_info::Kind::Value3(ready)) = result.data.kind else {
                panic!("{zone:?}: {:?}", result.data);
            };
            assert_eq!(ready.summary.logical, 1);
            assert!(matches!(
                ready.quota.kind,
                Some(v5::usage_dashboard_quota::Kind::Value3(_))
            ));
            for report in [ready.daily, ready.monthly, ready.breakdown] {
                let report = report.expect("requested report");
                assert_eq!(report.total.logical, 1, "{zone:?}");
                assert_eq!(report.total.cost, Some(0.25), "{zone:?}");
            }
        }
    }
    assert_eq!(
        isolated.load(Ordering::Relaxed),
        4,
        "dashboard queries shared command worker capacity"
    );
}

#[compio::test]
async fn missing_stage_returns_preparing_without_provider_resolution_or_pricing_even_on_refresh() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([86; 16], 1),
    )
    .unwrap();
    let provider_reads = Arc::new(AtomicUsize::new(0));
    let pricing_reads = Arc::new(AtomicUsize::new(0));
    let provider_calls = provider_reads.clone();
    let pricing_calls = pricing_reads.clone();
    let mut configured = services(LocalAuth::disabled(), true);
    let core = configured.core.as_mut().unwrap();
    core.provider_usage = Some(Arc::new(move |_| {
        provider_calls.fetch_add(1, Ordering::SeqCst);
        Err("Provider resolution is forbidden during a staged read".into())
    }));
    core.usage_dashboard = Some(usage_dashboard::Service::new(
        usage_view::Service::new(
            ycoding_core::session::store::Service::new(store.client()),
            Some(Arc::new(move |_| {
                pricing_calls.fetch_add(1, Ordering::SeqCst);
                Ok(None)
            })),
        ),
        core.generation.clone(),
        Arc::new(|| (1, 1)),
    ));
    let environment = Arc::new(Environment {
        services: configured,
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Staging::default(),
    });
    let descriptor = operation("usage.dashboard");
    let dispatcher = standard().unwrap();
    let mut outcomes = Vec::new();
    for (request_id, input) in [
        ("staged-dashboard-read", Domain::Object(vec![])),
        (
            "staged-dashboard-refresh",
            Domain::Object(vec![(
                "refresh".encode_utf16().collect(),
                Domain::Bool(true),
            )]),
        ),
    ] {
        let payload = domain_json::encode(
            &descriptor.request_type,
            &Domain::Object(vec![("payload".encode_utf16().collect(), input)]),
            65_536,
        )
        .unwrap();
        let result = ycoding_core::exec::timeout(
            std::time::Duration::from_secs(5),
            dispatcher.invoke(
                environment.clone(),
                "staged-dashboard-client".into(),
                v5::Request {
                    request_id: request_id.into(),
                    operation_id: descriptor.operation_id,
                    scope: machine(),
                    payload,
                },
            ),
        )
        .await
        .expect("staged read exceeded its time bound")
        .unwrap();
        let Settled::Result(result) = result else {
            panic!("a staged dashboard must settle inline");
        };
        outcomes.push(result.outcome);
    }
    assert_eq!(provider_reads.load(Ordering::SeqCst), 0);
    assert_eq!(pricing_reads.load(Ordering::SeqCst), 0);
    for outcome in outcomes {
        let Some(v5::result::Outcome::Success(payload)) = outcome else {
            panic!("missing staged data must return Preparing, got {outcome:?}");
        };
        let result = v5::UsageDashboardResult::decode(payload.payload.as_slice()).unwrap();
        let data = domain_json::decode(
            "ycoding.v5.UsageDashboard_Info",
            &result.data.encode_to_vec(),
        )
        .unwrap();
        assert_eq!(
            data,
            Domain::Object(vec![
                (
                    "status".encode_utf16().collect(),
                    Domain::Text("preparing".encode_utf16().collect())
                ),
                (
                    "quota".encode_utf16().collect(),
                    Domain::Object(vec![(
                        "status".encode_utf16().collect(),
                        Domain::Text("preparing".encode_utf16().collect())
                    )])
                ),
            ])
        );
    }
}

#[compio::test]
async fn dashboard_shows_provider_limits_without_matching_accounting_and_never_mixes_local_rates() {
    let _world = WORLD_USAGE.lock().await;
    use ycoding_core::{
        resources::{credential, model::quota},
        session::store::Service,
        ycoding_schema::{DomainDecode, location, parse_json, provider, schema::NonNegativeInt},
    };
    let store = world().store.clone();
    let views = usage_view::Service::new(Service::new(store.clone()), None);
    let unprepared_store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([88; 16], 1),
    )
    .unwrap();
    let unprepared_views = usage_view::Service::new(Service::new(unprepared_store.client()), None);
    let unprepared = Arc::new(
        quota::Service::new(
            credential::Service::new(store.clone()),
            quota::Endpoints::default(),
        )
        .unwrap()
        .with_store(unprepared_store.client()),
    );
    let quota = Arc::new(
        quota::Service::new(
            credential::Service::new(store.clone()),
            quota::Endpoints::default(),
        )
        .unwrap()
        .with_store(store.clone()),
    );
    let reference =
        location::Ref::decode(&parse_json(r#"{"directory":"/project"}"#).unwrap()).unwrap();
    assert!(
        unprepared
            .publish(
                &unprepared_views,
                &reference,
                1,
                &[provider::Id("fixture-quota".into())],
                NonNegativeInt::new(1000).unwrap()
            )
            .await
            .unwrap()
    );
    assert!(
        unprepared
            .prepared(&reference, 1)
            .unwrap()
            .unwrap()
            .accounting_revision
            .is_none()
    );
    let mut configured = services(LocalAuth::disabled(), true);
    let core = configured.core.as_mut().unwrap();
    let _location = core
        .locations
        .location(reference.directory.as_lossless(), None)
        .unwrap();
    core.platform_default_location = Some(reference.clone());
    let without_store = Arc::new(
        quota::Service::new(
            credential::Service::new(store.clone()),
            quota::Endpoints::default(),
        )
        .unwrap(),
    );
    let closed_store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([87; 16], 1),
    )
    .unwrap();
    let closed = Arc::new(
        quota::Service::new(
            credential::Service::new(store.clone()),
            quota::Endpoints::default(),
        )
        .unwrap()
        .with_store(closed_store.client()),
    );
    closed_store.shutdown().unwrap();
    let quotas = [quota.clone(), without_store, closed, unprepared];
    let active = Arc::new(AtomicUsize::new(0));
    core.provider_usage = Some(Arc::new({
        let quotas = quotas.clone();
        let active = active.clone();
        move |_| {
            Ok(ycoding_runtime::ProviderUsageServices {
                quota: quotas[active.load(Ordering::SeqCst)].clone(),
                generation: 1,
            })
        }
    }));
    let dashboard = usage_dashboard::Service::new(
        views.clone(),
        core.generation.clone(),
        Arc::new(|| (1000, 0)),
    );
    let input =
        ycoding_core::ycoding_schema::usage_dashboard::Input::decode(&parse_json("{}").unwrap())
            .unwrap();
    let _ = dashboard.read(
        ycoding_core::ycoding_schema::usage_dashboard::Quota::Preparing,
        &input,
    );
    core.usage_dashboard = Some(dashboard.clone());
    prepared_support::publish(&store, &views);
    for quota in &quotas[1..3] {
        assert!(
            quota
                .publish(
                    &views,
                    &reference,
                    1,
                    &[provider::Id("fixture-quota".into())],
                    NonNegativeInt::new(1000).unwrap()
                )
                .await
                .unwrap()
        );
        assert!(
            quota
                .prepared(&reference, 1)
                .unwrap()
                .unwrap()
                .accounting_revision
                .is_none()
        );
    }
    let environment = Arc::new(Environment {
        services: configured,
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Staging::default(),
    });
    let dispatcher = standard().unwrap();
    for (phase, index) in [
        ("unprepared", 3),
        ("absent", 1),
        ("closed", 2),
        ("matched", 0),
        ("invalidated", 0),
    ] {
        active.store(index, Ordering::SeqCst);
        if phase == "matched" {
            assert!(
                quota
                    .publish(
                        &views,
                        &reference,
                        1,
                        &[provider::Id("fixture-quota".into())],
                        NonNegativeInt::new(1000).unwrap()
                    )
                    .await
                    .unwrap()
            );
        } else if phase == "invalidated" {
            views.catalog_changed(Some(&reference), || {});
            prepared_support::publish(&store, &views);
        }
        let descriptor = operation("usage.dashboard");
        let payload = domain_json::encode(
            &descriptor.request_type,
            &Domain::Object(vec![(
                "payload".encode_utf16().collect(),
                Domain::Object(vec![]),
            )]),
            65_536,
        )
        .unwrap();
        let Settled::Result(result) = dispatcher
            .invoke(
                environment.clone(),
                "staged-revision-client".into(),
                v5::Request {
                    request_id: format!("dashboard-{phase}"),
                    operation_id: descriptor.operation_id,
                    scope: machine(),
                    payload,
                },
            )
            .await
            .unwrap()
        else {
            panic!("dashboard must settle inline")
        };
        let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
            panic!("dashboard read failed")
        };
        let result = v5::UsageDashboardResult::decode(payload.payload.as_slice()).unwrap();
        let Domain::Object(data) = domain_json::decode(
            "ycoding.v5.UsageDashboard_Info",
            &result.data.encode_to_vec(),
        )
        .unwrap() else {
            panic!("dashboard object expected")
        };
        assert_eq!(
            data.iter()
                .find(|(name, _)| name == &"status".encode_utf16().collect::<Vec<_>>())
                .unwrap()
                .1,
            Domain::Text("ready".encode_utf16().collect()),
            "{phase}"
        );
        if phase != "matched" {
            let Domain::Object(quota) = &data
                .iter()
                .find(|(name, _)| name == &"quota".encode_utf16().collect::<Vec<_>>())
                .unwrap()
                .1
            else {
                panic!("quota object expected")
            };
            let field = |object: &[(Vec<u16>, Domain)], key: &str| {
                object
                    .iter()
                    .find(|(name, _)| name == &key.encode_utf16().collect::<Vec<_>>())
                    .map(|(_, value)| value.clone())
            };
            let provider_only = phase != "invalidated";
            assert_eq!(
                field(quota, "status"),
                Some(Domain::Text(
                    if provider_only { "ready" } else { "preparing" }
                        .encode_utf16()
                        .collect()
                )),
                "{phase}"
            );
            if provider_only {
                let Some(Domain::Object(forecast)) = field(quota, "forecast") else {
                    panic!("{phase}: provider-only quota keeps its forecast object")
                };
                assert_eq!(
                    field(&forecast, "localRates"),
                    None,
                    "{phase}: local rates from another accounting revision never render"
                );
            }
        }
        let descriptor = operation("providerUsage.get");
        let Settled::Result(result) = dispatcher
            .invoke(
                environment.clone(),
                "staged-revision-client".into(),
                v5::Request {
                    request_id: format!("quota-{phase}"),
                    operation_id: descriptor.operation_id,
                    scope: machine(),
                    payload: v5::ProviderUsageGetRequest {
                        params: v5::ProviderUsageGetRequestParams {
                            provider_id: support::text("fixture-quota"),
                        },
                        query: v5::ProviderUsageQuery {
                            location: None,
                            refresh: Some(false),
                        },
                    }
                    .encode_to_vec(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("quota must settle inline")
        };
        if phase == "invalidated" {
            let Some(v5::result::Outcome::Error(error)) = result.outcome else {
                panic!("invalidated quota must be unavailable")
            };
            assert_eq!(error.type_name, "ycoding.v5.ServiceUnavailableError");
        } else {
            assert!(matches!(
                result.outcome,
                Some(v5::result::Outcome::Success(_))
            ));
        }
    }
    dashboard.shutdown().await.unwrap();
    for quota in quotas {
        quota.shutdown().await.unwrap();
    }
    unprepared_store.shutdown().unwrap();
}

#[compio::test]
async fn manual_refresh_acknowledges_promptly_with_last_good_during_lag_and_isolates_privacy_and_missing_quota()
 {
    let _world = WORLD_USAGE.lock().await;
    use ycoding_core::{
        resources::{credential, model::quota},
        session::store::Service,
        ycoding_schema::{location, parse_json, provider, provider_usage, schema::NonNegativeInt},
    };
    let store = world().store.clone();
    let views = usage_view::Service::new(Service::new(store.clone()), None);
    prepared_support::publish(&store, &views);
    let quota = Arc::new(
        quota::Service::new(
            credential::Service::new(store.clone()),
            quota::Endpoints::default(),
        )
        .unwrap()
        .with_store(store.clone()),
    );
    let reference =
        location::Ref::decode(&parse_json(r#"{"directory":"/project"}"#).unwrap()).unwrap();
    quota
        .observe(
            provider_usage::Observation {
                provider_id: provider::Id("fixture-lag".into()),
                label: "Fixture lag".into(),
                source: "response_stream".into(),
                stability: "observed".into(),
                observed_at: NonNegativeInt::new(1_000).unwrap(),
                windows: vec![provider_usage::Window {
                    group: None,
                    id: "window".into(),
                    label: "Window".into(),
                    unit: "percent".into(),
                    used: Some(25.0),
                    limit: None,
                    remaining: None,
                    unlimited: None,
                    reset_at: None,
                    period_seconds: None,
                }],
            },
            None,
        )
        .unwrap();
    assert!(
        quota
            .publish(
                &views,
                &reference,
                1,
                &[provider::Id("fixture-lag".into())],
                NonNegativeInt::new(1_000).unwrap(),
            )
            .await
            .unwrap()
    );
    let wakes = Arc::new(AtomicUsize::new(0));
    let observed = wakes.clone();
    let _obs = quota.observe_changes(move || {
        observed.fetch_add(1, Ordering::SeqCst);
        true
    });

    let mut configured = services(LocalAuth::disabled(), true);
    let core = configured.core.as_mut().unwrap();
    let _location = core
        .locations
        .location(reference.directory.as_lossless(), None)
        .unwrap();
    core.platform_default_location = Some(reference.clone());
    core.provider_usage = Some(Arc::new({
        let quota = quota.clone();
        move |_| {
            Ok(ycoding_runtime::ProviderUsageServices {
                quota: quota.clone(),
                generation: 1,
            })
        }
    }));
    let dashboard = usage_dashboard::Service::new(
        views.clone(),
        core.generation.clone(),
        Arc::new(|| (1_000, 0)),
    );
    core.usage_dashboard = Some(dashboard.clone());
    let environment = Arc::new(Environment {
        services: configured,
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Staging::default(),
    });
    let dispatcher = standard().unwrap();

    let call_dashboard = async |env: Arc<Environment>, id: &str, refresh: bool| {
        let descriptor = operation("usage.dashboard");
        let payload = domain_json::encode(
            &descriptor.request_type,
            &Domain::Object(vec![(
                "payload".encode_utf16().collect(),
                Domain::Object(vec![(
                    "refresh".encode_utf16().collect(),
                    Domain::Bool(refresh),
                )]),
            )]),
            65_536,
        )
        .unwrap();
        let Settled::Result(result) = dispatcher
            .invoke(
                env,
                "lag-client".into(),
                v5::Request {
                    request_id: id.into(),
                    operation_id: descriptor.operation_id,
                    scope: machine(),
                    payload,
                },
            )
            .await
            .unwrap()
        else {
            panic!("dashboard must settle inline")
        };
        let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
            panic!("dashboard read failed")
        };
        let decoded = v5::UsageDashboardResult::decode(payload.payload.as_slice()).unwrap();
        let Domain::Object(data) = domain_json::decode(
            "ycoding.v5.UsageDashboard_Info",
            &decoded.data.encode_to_vec(),
        )
        .unwrap() else {
            panic!("dashboard object expected")
        };
        data
    };
    let field = |entries: &[(Vec<u16>, Domain)], name: &str| {
        entries
            .iter()
            .find(|(key, _)| key == &name.encode_utf16().collect::<Vec<_>>())
            .unwrap()
            .1
            .clone()
    };

    let standard_read = call_dashboard(environment.clone(), "dash-read", false).await;
    assert_eq!(
        field(&standard_read, "status"),
        Domain::Text("ready".encode_utf16().collect())
    );
    let Domain::Object(standard_quota) = field(&standard_read, "quota") else {
        panic!("quota object expected")
    };
    assert_eq!(
        field(&standard_quota, "status"),
        Domain::Text("ready".encode_utf16().collect())
    );
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        0,
        "standard dashboard read must not trigger refresh"
    );

    store
        .submit(|tx| {
            ycoding_core::ycoding_store::project::ProjectTable::insert(
                tx,
                &ycoding_core::ycoding_store::project::Project {
                    id: "prj_dashboard_lag".into(),
                    worktree: "/project-lag".into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();

    let manual_refresh = call_dashboard(environment.clone(), "dash-refresh-1", true).await;
    assert_eq!(
        field(&manual_refresh, "status"),
        Domain::Text("ready".encode_utf16().collect())
    );
    let Domain::Object(lag_quota) = field(&manual_refresh, "quota") else {
        panic!("quota object expected")
    };
    assert_eq!(
        field(&lag_quota, "status"),
        Domain::Text("ready".encode_utf16().collect()),
        "manual refresh during projection lag must promptly return coherent last_good quota"
    );
    assert_eq!(wakes.load(Ordering::SeqCst), 1);

    for index in 0..3 {
        let descriptor = operation("providerUsage.get");
        let Settled::Result(result) = dispatcher
            .invoke(
                environment.clone(),
                "lag-client".into(),
                v5::Request {
                    request_id: format!("quota-refresh-{index}"),
                    operation_id: descriptor.operation_id,
                    scope: machine(),
                    payload: v5::ProviderUsageGetRequest {
                        params: v5::ProviderUsageGetRequestParams {
                            provider_id: support::text("fixture-lag"),
                        },
                        query: v5::ProviderUsageQuery {
                            location: None,
                            refresh: Some(true),
                        },
                    }
                    .encode_to_vec(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("quota get must settle inline")
        };
        assert!(matches!(
            result.outcome,
            Some(v5::result::Outcome::Success(_))
        ));
    }
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "repeated manual refreshes must coalesce into one wake"
    );

    store
        .submit(|tx| {
            ycoding_core::ycoding_store::analytics::privacy_changed(tx, Vec::new(), true)
                .map(|_| ())
        })
        .unwrap()
        .wait()
        .unwrap();

    let after_privacy = call_dashboard(environment.clone(), "dash-privacy", false).await;
    assert_eq!(
        field(&after_privacy, "status"),
        Domain::Text("preparing".encode_utf16().collect())
    );
    let descriptor = operation("providerUsage.get");
    let Settled::Result(quota_after_privacy) = dispatcher
        .invoke(
            environment.clone(),
            "lag-client".into(),
            v5::Request {
                request_id: "quota-privacy".into(),
                operation_id: descriptor.operation_id,
                scope: machine(),
                payload: v5::ProviderUsageGetRequest {
                    params: v5::ProviderUsageGetRequestParams {
                        provider_id: support::text("fixture-lag"),
                    },
                    query: v5::ProviderUsageQuery {
                        location: None,
                        refresh: Some(false),
                    },
                }
                .encode_to_vec(),
            },
        )
        .await
        .unwrap()
    else {
        panic!("quota get must settle inline")
    };
    let Some(v5::result::Outcome::Error(error)) = quota_after_privacy.outcome else {
        panic!("privacy change must fence last_good quota")
    };
    assert_eq!(error.type_name, "ycoding.v5.ServiceUnavailableError");

    prepared_support::publish(&store, &views);
    let mut missing_quota_services = services(LocalAuth::disabled(), true);
    let missing_core = missing_quota_services.core.as_mut().unwrap();
    let _loc = missing_core
        .locations
        .location(reference.directory.as_lossless(), None)
        .unwrap();
    missing_core.platform_default_location = Some(reference);
    missing_core.provider_usage = None;
    missing_core.usage_dashboard = Some(dashboard.clone());
    let missing_env = Arc::new(Environment {
        services: missing_quota_services,
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Staging::default(),
    });
    let isolated = call_dashboard(missing_env, "dash-missing-quota", false).await;
    assert_eq!(
        field(&isolated, "status"),
        Domain::Text("ready".encode_utf16().collect())
    );
    let Domain::Object(missing_quota) = field(&isolated, "quota") else {
        panic!("quota object expected")
    };
    assert_eq!(
        field(&missing_quota, "status"),
        Domain::Text("error".encode_utf16().collect())
    );

    dashboard.shutdown().await.unwrap();
    quota.shutdown().await.unwrap();
}

#[compio::test]
async fn provider_limits_survive_missing_failed_and_recovered_accounting_without_provider_calls() {
    let _world = WORLD_USAGE.lock().await;
    use ycoding_core::{
        resources::{credential, model::quota},
        session::store::Service,
        ycoding_schema::{location, parse_json, provider, schema::NonNegativeInt},
    };
    const TOKEN: &str = "tok-dashboard";
    let unprepared = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([89; 16], 1),
    )
    .unwrap();
    let credentials = credential::Service::new(unprepared.client());
    quota_support::account(&credentials, "cred_dashboard", "Dashboard", TOKEN).await;
    let endpoint = quota_support::Endpoint::start().await;
    let unprepared_views = usage_view::Service::new(Service::new(unprepared.client()), None);
    let quota = Arc::new(
        quota::Service::new(credentials, endpoint.endpoints())
            .unwrap()
            .with_store(unprepared.client()),
    );
    let reference =
        location::Ref::decode(&parse_json(r#"{"directory":"/project-accounting"}"#).unwrap())
            .unwrap();
    let published = ycoding_core::exec::timeout(
        std::time::Duration::from_secs(10),
        quota.publish(
            &unprepared_views,
            &reference,
            1,
            &[provider::Id("openai".into())],
            NonNegativeInt::new(1_000).unwrap(),
        ),
    )
    .await;
    assert!(
        matches!(published, Ok(Ok(true))),
        "provider limits publish without local accounting"
    );
    assert_eq!(endpoint.calls(TOKEN), 1);
    let world_store = world().store.clone();
    let world_views = usage_view::Service::new(Service::new(world_store.clone()), None);
    let environment = |views: &usage_view::Service| {
        let mut configured = services(LocalAuth::disabled(), true);
        let core = configured.core.as_mut().unwrap();
        let location = core
            .locations
            .location(reference.directory.as_lossless(), None)
            .unwrap();
        core.platform_default_location = Some(reference.clone());
        core.provider_usage = Some(Arc::new({
            let quota = quota.clone();
            move |_| {
                Ok(ycoding_runtime::ProviderUsageServices {
                    quota: quota.clone(),
                    generation: 1,
                })
            }
        }));
        let dashboard = usage_dashboard::Service::new(
            views.clone(),
            core.generation.clone(),
            Arc::new(|| (1_000, 0)),
        );
        core.usage_dashboard = Some(dashboard.clone());
        let environment = Arc::new(Environment {
            services: configured,
            urls: vec![],
            subscriptions: Subscriptions::default(),
            uploads: Staging::default(),
        });
        (environment, dashboard, location)
    };
    let dispatcher = standard().unwrap();
    let open = async |environment: &Arc<Environment>, id: &str| {
        let descriptor = operation("usage.dashboard");
        let payload = domain_json::encode(
            &descriptor.request_type,
            &Domain::Object(vec![(
                "payload".encode_utf16().collect(),
                Domain::Object(vec![]),
            )]),
            65_536,
        )
        .unwrap();
        let Settled::Result(result) = dispatcher
            .invoke(
                environment.clone(),
                "accounting-client".into(),
                v5::Request {
                    request_id: id.into(),
                    operation_id: descriptor.operation_id,
                    scope: machine(),
                    payload,
                },
            )
            .await
            .unwrap()
        else {
            panic!("dashboard must settle inline")
        };
        let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
            panic!("{id}: dashboard read failed")
        };
        let decoded = v5::UsageDashboardResult::decode(payload.payload.as_slice()).unwrap();
        let Domain::Object(data) = domain_json::decode(
            "ycoding.v5.UsageDashboard_Info",
            &decoded.data.encode_to_vec(),
        )
        .unwrap() else {
            panic!("dashboard object expected")
        };
        data
    };
    let field = |entries: &[(Vec<u16>, Domain)], name: &str| {
        entries
            .iter()
            .find(|(key, _)| key == &name.encode_utf16().collect::<Vec<_>>())
            .map(|(_, value)| value.clone())
    };
    let text = |value: &str| Some(Domain::Text(value.encode_utf16().collect()));
    let assert_provider_limits = |data: &[(Vec<u16>, Domain)], phase: &str| {
        let Some(Domain::Object(quota)) = field(data, "quota") else {
            panic!("{phase}: provider limits must accompany the dashboard, got {data:?}")
        };
        assert_eq!(field(&quota, "status"), text("ready"), "{phase}");
        let Some(Domain::List(providers)) = field(&quota, "providers") else {
            panic!("{phase}: provider snapshots expected")
        };
        assert!(
            providers.iter().any(|snapshot| matches!(
                snapshot,
                Domain::Object(snapshot) if field(snapshot, "providerID") == text("openai")
                    && field(snapshot, "status") == text("available")
                    && field(snapshot, "updatedAt") == Some(Domain::Number(1_000.0))
            )),
            "{phase}: the published provider snapshot is served, got {providers:?}"
        );
        let Some(Domain::Object(forecast)) = field(&quota, "forecast") else {
            panic!("{phase}: forecast object expected")
        };
        if field(data, "status") != text("ready") {
            assert_eq!(
                field(&forecast, "localRates"),
                None,
                "{phase}: local rates never render without matching accounting"
            );
        }
    };

    let (unprepared_environment, unprepared_dashboard, _unprepared_location) =
        environment(&unprepared_views);
    let missing = open(&unprepared_environment, "accounting-missing").await;
    assert_eq!(field(&missing, "status"), text("preparing"));
    assert_provider_limits(&missing, "missing accounting");

    unprepared_views.canonical_capacity_blocked(true);
    let failed = open(&unprepared_environment, "accounting-failed").await;
    assert_eq!(field(&failed, "status"), text("error"));
    assert_provider_limits(&failed, "failed accounting");

    prepared_support::publish(&world_store, &world_views);
    let (recovered_environment, recovered_dashboard, _recovered_location) =
        environment(&world_views);
    let recovered = open(&recovered_environment, "accounting-recovered").await;
    assert_eq!(field(&recovered, "status"), text("ready"));
    assert_provider_limits(&recovered, "recovered accounting");

    for index in 0..3 {
        open(
            &unprepared_environment,
            &format!("accounting-reopen-{index}"),
        )
        .await;
        open(&recovered_environment, &format!("recovered-reopen-{index}")).await;
    }
    assert_eq!(
        endpoint.calls(TOKEN),
        1,
        "opening Usage reads prepared limits and never calls the provider"
    );
    unprepared_dashboard.shutdown().await.unwrap();
    recovered_dashboard.shutdown().await.unwrap();
    quota.shutdown().await.unwrap();
    endpoint.close().await;
}

#[path = "usage_dashboard_staged/withdrawal.rs"]
mod withdrawal;
