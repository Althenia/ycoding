#[path = "../../core/tests/report_support/prepared.rs"]
mod prepared_support;
mod support;

use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
};
use futures_util::FutureExt;
use prost::{Message, Name};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use support::*;
use ycoding_core::exec::timeout;
use ycoding_core::usage_view;
use ycoding_core::ycoding_schema::{
    DomainDecode, model, parse_json, provider, provider_request, provider_usage,
    schema::NonNegativeInt,
};
use ycoding_core::ycoding_store::{
    KeyPart,
    resources::{Request, Secret},
    session::{Document, SessionTable},
    tuple_key,
};
use ycoding_core::{
    resources::{credential, model::quota},
    session::usage_read::{Pricing, PricingRef},
};
use ycoding_protocol::v5;
use ycoding_runtime::{LocalAuth, ProviderUsageServices, standard};

static SERIAL: maitake_sync::Mutex<()> = maitake_sync::Mutex::new(());
const GENERATION: u64 = 1;

async fn publish(
    quota: &quota::Service,
    views: &usage_view::Service,
    providers: &[&str],
    directory: &str,
    now: i64,
) {
    let reference = ycoding_core::ycoding_schema::location::Ref::decode(
        &parse_json(&format!(r#"{{"directory":"{directory}"}}"#)).unwrap(),
    )
    .unwrap();
    assert!(
        quota
            .publish(
                views,
                &reference,
                GENERATION,
                &providers
                    .iter()
                    .map(|id| provider::Id((*id).into()))
                    .collect::<Vec<_>>(),
                NonNegativeInt::new(now).unwrap()
            )
            .await
            .unwrap()
    );
}

fn location(directory: &str) -> v5::Scope {
    v5::Scope {
        target: Some(v5::scope::Target::Location(text(directory))),
    }
}

async fn seed() {
    let baseline = world()
        .store
        .snapshot()
        .unwrap()
        .get::<SessionTable>(&tuple_key(&[KeyPart::String(&"ses_get".into())]))
        .unwrap()
        .unwrap();
    let rows = (0..3)
        .map(|index| {
            let mut row = baseline.clone();
            row.id = format!("ses_usage_op_{index}").as_str().into();
            row.directory = if index == 2 {
                "/other".into()
            } else {
                "/project".into()
            };
            row.parent_id = (index == 1).then(|| "ses_usage_op_0".into());
            row.time_archived = (index == 2).then_some(1);
            row
        })
        .collect::<Vec<_>>();
    let requests = rows
        .iter()
        .enumerate()
        .map(|(index, session)| Request {
            id: format!("prq_usage_op_{index}").as_str().into(),
            session_id: session.id.clone(),
            input_id: None,
            assistant_message_id: None,
            connection_identity_digest: None,
            source: if index == 1 {
                "title".into()
            } else {
                "step".into()
            },
            agent: "build".into(),
            model: Document::from_domain(&model::Ref {
                id: format!("model_{index}").as_str().into(),
                provider_id: provider::Id("openai".into()),
                variant: None,
                profile: None,
            })
            .unwrap(),
            route_id: "private-route".into(),
            prompt_cache_key: "private-namespace".into(),
            system_digest: "private-system".into(),
            tool_digest: "private-tool".into(),
            request: 1,
            attempts: 1,
            invalidation: "first-request".into(),
            continuation: "full".into(),
            usage_reported: Some(1),
            cache_read_reported: Some(1),
            cache_write_reported: None,
            timing: None,
            cost: (index != 2).then_some(index as f64),
            tokens: Document::new(
                parse_json(r#"{"input":10,"output":2,"reasoning":3,"cache":{"read":4,"write":5}}"#)
                    .unwrap(),
            )
            .unwrap(),
            time_created: [1_761_438_600_000, 1_761_442_200_000, 1_761_445_800_000][index],
            usage_anchor: None,
            outcome: None,
        })
        .collect::<Vec<_>>();
    world()
        .store
        .submit(move |tx| {
            for row in &rows {
                SessionTable::insert(tx, row)?;
            }
            for row in &requests {
                support::usage::retained(tx, row)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

fn report_query(group: i32) -> v5::SessionUsageReportQuery {
    v5::SessionUsageReportQuery {
        group,
        provider_id: None,
        model_id: None,
        profile: None,
        selected_effort: None,
        time_zone: None,
        from: None,
        to: None,
        offset: None,
        limit: None,
        sort: None,
        order: None,
        scope: None,
    }
}

#[compio::test]
async fn backend_reads_are_global_preserve_queries_prices_and_validate_zones_on_the_wire() {
    let _serial = SERIAL.lock().await;
    timeout(Duration::from_secs(60), async {
        seed().await;
        let config = services(LocalAuth::disabled(), true);
        let views = usage_view::Service::new(
            world().core.sessions.clone(),
            Some(Arc::new(|reference: &PricingRef| {
                assert_eq!(reference.directory.as_str(), Some("/other"));
                Ok(Some(Pricing {
                    provider: vec![
                        model::Cost::decode(
                            &parse_json(
                                r#"{"input":200000,"output":0,"cache":{"read":0,"write":0}}"#,
                            )
                            .unwrap(),
                        )
                        .unwrap(),
                    ],
                    router: vec![],
                }))
            })),
        );
        prepared_support::publish(&world().store, &views);
        let inputs = [
            r#"{"group":"session","timeZone":"Asia/Kathmandu","from":1761438600000,"to":1761445800001,"offset":1,"limit":1,"sort":"cost","order":"desc"}"#,
            r#"{"group":"hour","timeZone":"Europe/Berlin"}"#,
        ]
        .map(|input| provider_request::ReportInput::decode(&parse_json(input).unwrap()).unwrap());
        views.refresh_prepared(&inputs).unwrap();
        world()
            .store
            .analytics()
            .unwrap()
            .prepare_presentations()
            .unwrap();
        assert!(views.read_prepared(&inputs).unwrap().is_some());
        let server = start(config, standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let summary: v5::UsageGetResult = success(
            client
                .call(
                    "usage.get",
                    machine(),
                    v5::UsageGetRequest {}.encode_to_vec(),
                )
                .await,
        );
        assert_eq!(
            (
                summary.data.logical,
                summary.data.physical,
                summary.data.helpers
            ),
            (3, 3, 1)
        );
        assert_eq!(summary.data.cost, Some(3.0));
        assert_eq!(summary.data.tokens.reasoning, 9.0);
        assert_eq!(
            summary.data.models.unwrap().items[0].cost_provenance,
            Some(2)
        );
        let report: v5::UsageReportResult = success(
            client
                .call(
                    "usage.report",
                    machine(),
                    v5::UsageReportRequest { additions: None,
                        query: v5::SessionUsageReportQuery {
                            time_zone: Some(text("Asia/Kathmandu")),
                            from: Some(1_761_438_600_000),
                            to: Some(1_761_445_800_001),
                            offset: Some(1),
                            limit: Some(1),
                            sort: Some(3),
                            order: Some(2),
                            ..report_query(5)
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        assert_eq!(report.data.row_count, 3);
        assert_eq!(report.data.next_offset, Some(2));
        assert_eq!(units(&report.data.rows.items[0].key), "ses_usage_op_1");
        assert_eq!(report.data.total.logical, 3);
        assert_eq!(report.data.total.cost, Some(3.0));
        let bytes = report.encode_to_vec();
        for private in [
            "private-route",
            "private-namespace",
            "private-system",
            "private-tool",
            "prq_usage_op",
        ] {
            assert!(!String::from_utf8_lossy(&bytes).contains(private));
        }
        let zoned: v5::UsageReportResult = success(
            client
                .call(
                    "usage.report",
                    machine(),
                    v5::UsageReportRequest { additions: None,
                        query: v5::SessionUsageReportQuery {
                            time_zone: Some(text("Europe/Berlin")),
                            ..report_query(2)
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        assert_eq!(
            zoned
                .data
                .rows
                .items
                .iter()
                .map(|r| units(&r.key))
                .collect::<Vec<_>>(),
            [
                "2025-10-26T02:00:00+02:00",
                "2025-10-26T02:00:00+01:00",
                "2025-10-26T03:00:00+01:00"
            ]
        );
        let invalid = rejected(
            client
                .call(
                    "usage.report",
                    machine(),
                    v5::UsageReportRequest { additions: None,
                        query: v5::SessionUsageReportQuery {
                            time_zone: Some(text("Mars/Olympus_Mons")),
                            ..report_query(1)
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        let error = v5::InvalidRequestError::decode(invalid.payload.as_slice()).unwrap();
        assert_eq!(error.field.as_ref().map(units).as_deref(), Some("timeZone"));
        assert_eq!(units(&error.message), "Invalid IANA time zone");
        for name in ["usage.get", "usage.report"] {
            let roles = operation(name).roles;
            for role in [
                v5::PeerRole::LocalClient,
                v5::PeerRole::RemoteClient,
                v5::PeerRole::Relay,
            ] {
                assert!(roles.contains(&(role as i32)));
            }
        }
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

fn query(refresh: Option<bool>) -> v5::ProviderUsageQuery {
    v5::ProviderUsageQuery {
        location: None,
        refresh,
    }
}

async fn get(
    client: &mut Client,
    directory: &str,
    provider: &str,
    refresh: Option<bool>,
) -> v5::ProviderUsageGetResult {
    success(
        client
            .call(
                "providerUsage.get",
                location(directory),
                v5::ProviderUsageGetRequest {
                    params: v5::ProviderUsageGetRequestParams {
                        provider_id: text(provider),
                    },
                    query: query(refresh),
                }
                .encode_to_vec(),
            )
            .await,
    )
}

fn observe(service: &quota::Service, used: Option<f64>) {
    service
        .observe(
            provider_usage::Observation {
                provider_id: provider::Id("fixture-stream".into()),
                label: "Synthetic stream".into(),
                source: "response_stream".into(),
                stability: "observed".into(),
                observed_at: NonNegativeInt::new(100).unwrap(),
                windows: vec![provider_usage::Window {
                    id: "window".into(),
                    label: "5-hour window".into(),
                    group: None,
                    unit: "percent".into(),
                    used,
                    limit: None,
                    remaining: None,
                    unlimited: None,
                    reset_at: Some(NonNegativeInt::new(1791876076000).unwrap()),
                    period_seconds: Some(NonNegativeInt::new(18000).unwrap()),
                }],
            },
            None,
        )
        .unwrap();
}

#[compio::test]
async fn quotas_are_location_owned_normalized_and_best_effort_with_stale_and_partial_failures() {
    let _serial = SERIAL.lock().await;
    timeout(Duration::from_secs(60), async {
        let credentials = credential::Service::new(world().store.clone());
        let secret = Secret::new(parse_json(r#"{"type":"key","key":"synthetic-private-key"}"#).unwrap()).unwrap();
        credentials
            .create(
                "private-credential-router".into(),
                "openrouter".into(),
                Some("Work".into()),
                secret.clone(),
                1,
            )
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let openrouter_mode = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let (stop, mut stopped) = futures_channel::oneshot::channel();
        let worker = ycoding_core::exec::spawn_local({
            let openrouter_mode = openrouter_mode.clone();
            async move {
                loop {
                    let (mut socket, _) = futures_util::select! {
                        _ = stopped => break,
                        accepted = listener.accept().fuse() => accepted.unwrap(),
                    };
                    let mut raw = Vec::new();
                    let mut buf = Vec::with_capacity(4096);
                    loop {
                        buf.clear();
                        let BufResult(res, next) = socket.read(buf).await;
                        buf = next;
                        let count = res.unwrap();
                        if count == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buf[..count]);
                        if let Some(pos) = raw.iter().position(|&b| b == b'\n') {
                            raw.truncate(pos + 1);
                            break;
                        }
                    }
                    let line = String::from_utf8(raw).unwrap();
                    let mut request = line.split_whitespace();
                    let method = request.next().unwrap();
                    let path = request.next().unwrap();
                    assert_eq!(request.next(), Some("HTTP/1.1"));
                    assert_eq!(request.next(), None);
                    let mode = openrouter_mode.load(std::sync::atomic::Ordering::SeqCst);
                    let (status, body) = match (method, path, mode) {
                        ("GET", "/key", 2) => (403, r#"{"token":"synthetic-private-key"}"#),
                        ("GET", "/key", 1) => (503, r#"{"token":"synthetic-private-key"}"#),
                        ("GET", "/key", _) => (200, r#"{"data":{"usage_daily":0,"limit":null,"limit_remaining":null,"email":"private@example.invalid","credentialID":"private-credential-router"}}"#),
                        ("GET", "/credits", _) => (403, "{}"),
                        _ => panic!("unexpected synthetic quota route {method} {path}"),
                    };
                    socket.write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())).await.0.unwrap();
                }
            }
        });
        let quota = Arc::new(quota::Service::new(credentials.clone(), quota::Endpoints(BTreeMap::from([("openrouter".into(), endpoint.clone())]))).unwrap().with_store(world().store.clone()));
        let other = Arc::new(quota::Service::new(credentials, quota::Endpoints(BTreeMap::from([("openrouter".into(), endpoint)]))).unwrap().with_store(world().store.clone()));
        observe(&quota, Some(0.0));
        observe(&other, None);
        let mut config = services(LocalAuth::disabled(), true);
        config.core.as_mut().unwrap().provider_usage = Some(Arc::new({
            let quota = quota.clone(); let other = other.clone();
            move |info| Ok(ProviderUsageServices {
                quota: if info.directory.as_lossless().as_str() == Some("/project") { quota.clone() } else { other.clone() },
                generation: GENERATION,
            })
        }));
        let _locations = [config.core.as_ref().unwrap().locations.location(&"/project".into(), None).unwrap(), config.core.as_ref().unwrap().locations.location(&"/project/team".into(), None).unwrap()];
        let server = start(config, standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        quota.get(provider::Id("openrouter".into()), None, false, 100).await;
        let views = usage_view::Service::new(world().core.sessions.clone(), None);
        prepared_support::publish(&world().store, &views);
        publish(&quota, &views, &["fixture-stream", "openrouter"], "/project", 100).await;
        publish(&other, &views, &["fixture-stream"], "/project/team", 100).await;
        let first = get(&mut client, "/project", "openrouter", None).await;
        assert_eq!(units(&first.location.directory), "/project");
        assert_eq!((first.data.status, first.data.source, first.data.stability), (1, 1, 1));
        let window = &first.data.windows.items[0];
        assert_eq!((window.used, window.limit, window.remaining), (Some(0.0), None, None));
        let queued: v5::ProviderUsageGetResult = success(client.call("providerUsage.get", location("/project"), v5::ProviderUsageGetRequest { params: v5::ProviderUsageGetRequestParams { provider_id: text("openrouter") }, query: query(Some(true)) }.encode_to_vec()).await);
        assert_eq!(queued.data, first.data);
        openrouter_mode.store(1, std::sync::atomic::Ordering::SeqCst);
        quota.get(provider::Id("openrouter".into()), None, true, 101).await;
        other.get(provider::Id("openrouter".into()), None, false, 101).await;
        publish(&quota, &views, &["fixture-stream", "openrouter"], "/project", 101).await;
        publish(&other, &views, &["fixture-stream", "openrouter"], "/project/team", 101).await;
        let stale = get(&mut client, "/project", "openrouter", Some(false)).await;
        assert_eq!((stale.data.status, stale.data.source, stale.data.stability), (2, 1, 1));
        assert_eq!(stale.data.windows.items[0].used, Some(0.0));
        assert_eq!(stale.data.message.as_ref().map(units).as_deref(), Some("Provider usage refresh failed"));
        let stream = get(&mut client, "/project", "fixture-stream", Some(false)).await;
        assert_eq!((stream.data.source, stream.data.stability), (6, 3));
        assert_eq!(stream.data.windows.items[0].used, Some(0.0));
        assert_eq!(units(&stream.data.windows.items[0].label), "5-hour window");
        assert_eq!(stream.data.windows.items[0].reset_at, Some(1791876076000));
        let absent = get(&mut client, "/project/team", "fixture-stream", Some(false)).await;
        assert_eq!(units(&absent.location.directory), "/project/team");
        assert_eq!(absent.data.windows.items[0].used, None);
        let list: v5::ProviderUsageListResult = success(client.call("providerUsage.list", location("/project"), v5::ProviderUsageListRequest { query: query(Some(false)) }.encode_to_vec()).await);
        assert_eq!(list.data.items.len(), 2);
        assert_eq!(list.data.items.iter().map(|snapshot| units(&snapshot.provider_id)).collect::<Vec<_>>(), ["fixture-stream", "openrouter"]);
        assert_eq!(list.data.items.iter().find(|snapshot| units(&snapshot.provider_id) == "fixture-stream").unwrap().status, 1);
        assert_eq!(list.data.items.iter().find(|snapshot| units(&snapshot.provider_id) == "openrouter").unwrap().status, 2);
        let team_error = get(&mut client, "/project/team", "openrouter", Some(false)).await;
        assert_eq!(team_error.data.status, 5);
        openrouter_mode.store(2, std::sync::atomic::Ordering::SeqCst);
        other.get(provider::Id("openrouter".into()), None, true, 102).await;
        publish(&other, &views, &["fixture-stream", "openrouter"], "/project/team", 102).await;
        let unauthorized = get(&mut client, "/project/team", "openrouter", Some(false)).await;
        assert_eq!(units(&unauthorized.location.directory), "/project/team");
        assert_eq!(unauthorized.data.status, 4);
        assert!(unauthorized.data.windows.items.is_empty());
        assert_eq!(unauthorized.data.message.as_ref().map(units).as_deref(), Some("Provider usage credentials are unauthorized"));
        for bytes in [first.encode_to_vec(), stale.encode_to_vec(), list.encode_to_vec(), unauthorized.encode_to_vec()] {
            let payload = String::from_utf8_lossy(&bytes);
            for private in ["synthetic-private-key", "private-credential", "private@example", "usage_daily", "limit_remaining", "authorization"] { assert!(!payload.contains(private)); }
        }
        let mismatch = rejected(client.call("providerUsage.list", location("/project"), v5::ProviderUsageListRequest { query: v5::ProviderUsageQuery { location: Some(v5::ProviderUsageQueryLocation { directory: Some(text("/other")), workspace: None }), refresh: None } }.encode_to_vec()).await);
        assert_eq!(mismatch.type_name, v5::InvalidRequestError::full_name());
        stop.send(()).unwrap();
        worker.await.unwrap();
        server.shutdown().await.unwrap();
        quota.shutdown().await.unwrap(); other.shutdown().await.unwrap();
    }).await.unwrap();
}

#[compio::test]
async fn quota_resolver_absence_is_unavailable_but_retired_ids_are_rejected() {
    let _serial = SERIAL.lock().await;
    let config = services(LocalAuth::disabled(), true);
    let _location = config
        .core
        .as_ref()
        .unwrap()
        .locations
        .location(&"/project".into(), None)
        .unwrap();
    let server = start(config, standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let error = rejected(
        client
            .call(
                "providerUsage.list",
                location("/project"),
                v5::ProviderUsageListRequest { query: query(None) }.encode_to_vec(),
            )
            .await,
    );
    assert_eq!(error.type_name, v5::ServiceUnavailableError::full_name());
    for provider in ["muse", "cursor", "github-copilot", "xai", "opencode-go"] {
        let error = rejected(
            client
                .call(
                    "providerUsage.get",
                    location("/project"),
                    v5::ProviderUsageGetRequest {
                        params: v5::ProviderUsageGetRequestParams {
                            provider_id: text(provider),
                        },
                        query: query(Some(true)),
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        assert_eq!(error.type_name, v5::InvalidRequestError::full_name());
        let invalid = v5::InvalidRequestError::decode(error.payload.as_slice()).unwrap();
        assert_eq!(units(&invalid.message), "Provider no longer supported");
    }
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn response_stream_list_keeps_each_profile_and_the_unbound_observation_separate() {
    let _serial = SERIAL.lock().await;
    timeout(Duration::from_secs(30), async {
        let credentials = credential::Service::new(world().store.clone());
        let secret =
            Secret::new(parse_json(r#"{"type":"key","key":"fixture-stream-key"}"#).unwrap())
                .unwrap();
        let quota = Arc::new(
            quota::Service::new(credentials.clone(), quota::Endpoints::default())
                .unwrap()
                .with_store(world().store.clone()),
        );
        let mut created = Vec::new();
        for (index, label) in ["Work", "Personal"].iter().enumerate() {
            let saved = credentials
                .create(
                    format!("private-profile-{index}").as_str().into(),
                    "fixture-stream".into(),
                    Some((*label).into()),
                    secret.clone(),
                    1,
                )
                .await
                .unwrap();
            created.push(saved.id().clone());
            quota
                .observe(
                    provider_usage::Observation {
                        provider_id: provider::Id("fixture-stream".into()),
                        label: "Synthetic stream".into(),
                        source: "response_stream".into(),
                        stability: "observed".into(),
                        observed_at: NonNegativeInt::new(100).unwrap(),
                        windows: vec![provider_usage::Window {
                            id: "weekly".into(),
                            label: "Weekly".into(),
                            group: None,
                            unit: "percent".into(),
                            used: Some(index as f64),
                            limit: None,
                            remaining: None,
                            unlimited: None,
                            reset_at: None,
                            period_seconds: Some(NonNegativeInt::new(604800).unwrap()),
                        }],
                    },
                    Some(ycoding_core::resources::model::account_identity(&saved)),
                )
                .unwrap();
        }
        observe(&quota, Some(9.0));
        let mut config = services(LocalAuth::disabled(), true);
        config.core.as_mut().unwrap().provider_usage = Some(Arc::new({
            let quota = quota.clone();
            move |_| {
                Ok(ProviderUsageServices {
                    quota: quota.clone(),
                    generation: GENERATION,
                })
            }
        }));
        let _location = config
            .core
            .as_ref()
            .unwrap()
            .locations
            .location(&"/project".into(), None)
            .unwrap();
        let server = start(config, standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let views = usage_view::Service::new(world().core.sessions.clone(), None);
        prepared_support::publish(&world().store, &views);
        publish(
            &quota,
            &views,
            &["fixture-stream", "fixture-stream"],
            "/project",
            100,
        )
        .await;
        let list: v5::ProviderUsageListResult = success(
            client
                .call(
                    "providerUsage.list",
                    location("/project"),
                    v5::ProviderUsageListRequest {
                        query: query(Some(false)),
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        assert_eq!(list.data.items.len(), 3);
        assert_eq!(
            list.data
                .items
                .iter()
                .map(|snapshot| (
                    snapshot.profile.as_ref().map(units),
                    snapshot.windows.items[0].used
                ))
                .collect::<Vec<_>>(),
            [
                (Some("Personal".into()), Some(1.0)),
                (Some("Work".into()), Some(0.0)),
                (None, Some(9.0))
            ]
        );
        assert!(!String::from_utf8_lossy(&list.encode_to_vec()).contains("private-profile"));
        server.shutdown().await.unwrap();
        quota.shutdown().await.unwrap();
        for id in created {
            credentials.remove(id, 101).await.unwrap();
        }
    })
    .await
    .unwrap();
}
