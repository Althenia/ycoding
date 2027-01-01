#[allow(dead_code)]
#[path = "support/launcher.rs"]
mod launcher;
mod support;

use launcher::{Directory, Runtime};
use prost::Message;
use std::time::{SystemTime, UNIX_EPOCH};
use support::wire;
use support::{Client, basic, machine, session_scope, success, text, units};
use ycoding_core::ycoding_schema::parse_json;
use ycoding_core::ycoding_store::{Options, Store, native, resources::Request, session::Document};
use ycoding_protocol::connection::Outcome;
use ycoding_protocol::v5;

async fn start(directory: &Directory) -> (Runtime, Client) {
    use ycoding_runtime::launch::{Parsed, parse_launch};
    let mut command = directory.command(env!("CARGO_PKG_VERSION"), "latest");
    let Parsed::Run(config) = parse_launch(&["serve".into(), "--stdio".into()], |key| {
        command
            .get_envs()
            .find_map(|(name, value)| (name == key).then(|| value?.to_str().map(str::to_owned))?)
    })
    .unwrap() else {
        panic!("missing runtime configuration")
    };
    assert!(config.password_generated);
    command
        .current_dir(&directory.0)
        .env("YCODING_PASSWORD", &config.password);
    let runtime = Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = parse_json(&runtime.ready()).unwrap();
    let address = launcher::string(&ready, "url")
        .strip_prefix("http://")
        .unwrap()
        .parse()
        .unwrap();
    let client = Client::open(address, &[("authorization", basic(&config.password))])
        .await
        .unwrap();
    (runtime, client)
}

async fn eventually<Q: Message, R: Message + Default>(
    client: &mut Client,
    name: &str,
    scope: v5::Scope,
    request: Q,
) -> R {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let outcome = client
            .call(name, scope.clone(), request.encode_to_vec())
            .await;
        if !matches!(&outcome, Outcome::Rejected(_)) || std::time::Instant::now() >= deadline {
            return success(outcome);
        }
        ycoding_core::exec::sleep(std::time::Duration::from_millis(100)).await;
    }
}

fn stop(mut runtime: Runtime, client: Client) {
    drop(client);
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
}

async fn create(directory: &Directory, client: &mut Client) -> String {
    let location = directory.0.to_str().unwrap();
    let session: v5::SessionCreateResult = wire::ask(
        client,
        "session.create",
        wire::location_scope(location),
        v5::SessionCreateRequest {
            payload: v5::SessionCreateRequestPayload {
                location: Some(v5::LocationRef {
                    directory: text(location),
                    workspace_id: None,
                }),
                ..Default::default()
            },
        },
    )
    .await;
    units(&session.data.id)
}

#[compio::test]
async fn isolated_usage_reads_need_no_client_retry_on_boot_or_restart() {
    let directory = Directory::new();
    let (mut runtime, mut client) = start(&directory).await;
    let id = create(&directory, &mut client).await;
    for restart in 0..=1 {
        let started = std::time::Instant::now();
        let summary: v5::SessionUsageResult = wire::ask(
            &mut client,
            "session.usage",
            session_scope(&id),
            v5::SessionUsageRequest {
                params: v5::SessionUsageRequestParams {
                    session_id: text(&id),
                },
                query: None,
            },
        )
        .await;
        assert_eq!(summary.data.logical, 0);
        let report: v5::SessionUsageReportResult = wire::ask(
            &mut client,
            "session.usageReport",
            session_scope(&id),
            v5::SessionUsageReportRequest {
                params: v5::SessionUsageReportRequestParams {
                    session_id: text(&id),
                },
                query: query(),
                additions: None,
            },
        )
        .await;
        let all: v5::UsageGetResult =
            wire::ask(&mut client, "usage.get", machine(), v5::UsageGetRequest {}).await;
        let grouped: v5::UsageReportResult = wire::ask(
            &mut client,
            "usage.report",
            machine(),
            v5::UsageReportRequest {
                query: query(),
                additions: None,
            },
        )
        .await;
        assert_eq!(
            (
                report.data.total.logical,
                all.data.logical,
                grouped.data.total.logical
            ),
            (0, 0, 0)
        );
        eprintln!(
            "restart={restart} first four reads: {:?}",
            started.elapsed()
        );
        stop(runtime, client);
        if restart == 1 {
            break;
        }
        (runtime, client) = start(&directory).await;
    }
}

#[compio::test]
async fn isolated_usage_stage_rejects_a_concurrent_session_rename() {
    use ycoding_core::session::{lifecycle::Change, store::Service};
    use ycoding_core::ycoding_store::analytics::{self, UsageStageFence};
    let directory = Directory::new();
    let (runtime, mut client) = start(&directory).await;
    let id = create(&directory, &mut client).await;
    stop(runtime, client);
    let store = Store::open(
        directory.0.join("data/ycoding/core.redb"),
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
    )
    .unwrap();
    let client = store.client();
    let sessions = Service::new(client.clone());
    let id = ycoding_core::ycoding_schema::session::Id::new(id).unwrap();
    let reports = support::report_support::start(client.clone());
    let handle = client.analytics().unwrap();
    let snapshot = client.snapshot().unwrap();
    let fence = UsageStageFence {
        delivery: UsageStageFence::capture_delivery(&snapshot, &client)
            .unwrap()
            .unwrap(),
        source_versions: UsageStageFence::versions(
            &snapshot,
            ycoding_core::usage_view::USAGE_SOURCE_TABLES,
        )
        .unwrap(),
        epoch: Default::default(),
        expected_epoch: 0,
        price_epochs: Default::default(),
    };
    drop(snapshot);
    let build = handle.begin_usage(fence).unwrap();
    let started = std::time::Instant::now();
    let title = env!("CARGO_PKG_NAME");
    assert!(
        sessions
            .change(&id, Change::Rename(title.into()))
            .await
            .unwrap()
    );
    assert_eq!(
        sessions.get(&id).unwrap().unwrap().title.as_str(),
        Some(title)
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    let result = handle.publish_usage(build);
    if result.is_err() {
        handle.abort_usage(build, false).unwrap();
    }
    drop(reports);
    store.shutdown().unwrap();
    assert!(
        matches!(result, Err(analytics::Error::Unavailable)),
        "source write must reject the in-flight publication: {result:?}"
    );
}

#[compio::test]
async fn first_usage_read_returns_the_persisted_totals_from_the_proactively_prepared_summary() {
    let directory = Directory::new();
    let (runtime, mut client) = start(&directory).await;
    let location = directory.0.to_str().unwrap();
    let session: v5::SessionCreateResult = wire::ask(
        &mut client,
        "session.create",
        wire::location_scope(location),
        v5::SessionCreateRequest {
            payload: v5::SessionCreateRequestPayload {
                location: Some(v5::LocationRef {
                    directory: text(location),
                    workspace_id: None,
                }),
                ..Default::default()
            },
        },
    )
    .await;
    let id = units(&session.data.id);
    stop(runtime, client);

    let store = Store::open(
        directory.0.join("data/ycoding/core.redb"),
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
    )
    .unwrap();
    let row = Request {
        id: "prq_first_usage_read".into(),
        session_id: id.as_str().into(),
        input_id: None,
        assistant_message_id: None,
        connection_identity_digest: None,
        source: "step".into(),
        agent: "build".into(),
        model: Document::new(parse_json(r#"{"providerID":"fixture","id":"model"}"#).unwrap())
            .unwrap(),
        route_id: "fixture-route".into(),
        prompt_cache_key: "fixture-cache".into(),
        system_digest: "fixture-system".into(),
        tool_digest: "fixture-tools".into(),
        request: 1,
        attempts: 1,
        invalidation: "first-request".into(),
        continuation: "full".into(),
        usage_reported: Some(1),
        cache_read_reported: None,
        cache_write_reported: None,
        timing: None,
        cost: None,
        tokens: Document::new(
            parse_json(r#"{"input":5,"output":2,"reasoning":0,"cache":{"read":0,"write":0}}"#)
                .unwrap(),
        )
        .unwrap(),
        time_created: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
        usage_anchor: None,
        outcome: Some("completed".into()),
    };
    store
        .submit(move |tx| support::usage::retained(tx, &row))
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();

    let (runtime, mut client) = start(&directory).await;
    let summary: v5::SessionUsageResult = eventually(
        &mut client,
        "session.usage",
        session_scope(&id),
        v5::SessionUsageRequest {
            params: v5::SessionUsageRequestParams {
                session_id: text(&id),
            },
            query: None,
        },
    )
    .await;
    assert_eq!(
        (
            summary.data.logical,
            summary.data.tokens.input,
            summary.data.tokens.output
        ),
        (1, 5.0, 2.0)
    );
    assert_eq!(summary.data.scope, Some(1));
    let subtree: v5::SessionUsageResult = success(
        client
            .call(
                "session.usage",
                session_scope(&id),
                v5::SessionUsageRequest {
                    params: v5::SessionUsageRequestParams {
                        session_id: text(&id),
                    },
                    query: Some(v5::SessionUsageRequestQuery {
                        scope: Some(v5::SessionUsageScope::SessionusagescopeSubtree as i32),
                    }),
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert_eq!(
        (
            subtree.data.scope,
            subtree.data.logical,
            subtree.data.tokens.input
        ),
        (Some(1), 1, 5.0),
        "a childless Session's subtree read reuses its prepared own summary"
    );
    let report: v5::SessionUsageReportResult = eventually(
        &mut client,
        "session.usageReport",
        session_scope(&id),
        v5::SessionUsageReportRequest {
            additions: None,
            params: v5::SessionUsageReportRequestParams {
                session_id: text(&id),
            },
            query: query(),
        },
    )
    .await;
    assert_eq!(report.data.total.logical, 1);
    stop(runtime, client);

    let (runtime, mut client) = start(&directory).await;
    let report: v5::UsageReportResult = eventually(
        &mut client,
        "usage.report",
        machine(),
        v5::UsageReportRequest {
            additions: None,
            query: query(),
        },
    )
    .await;
    assert_eq!(report.data.total.logical, 1);
    let summary: v5::UsageGetResult =
        eventually(&mut client, "usage.get", machine(), v5::UsageGetRequest {}).await;
    assert_eq!(
        (
            summary.data.logical,
            summary.data.tokens.input,
            summary.data.tokens.output
        ),
        (1, 5.0, 2.0)
    );
    stop(runtime, client);
}

fn query() -> v5::SessionUsageReportQuery {
    v5::SessionUsageReportQuery {
        group: 1,
        ..Default::default()
    }
}
