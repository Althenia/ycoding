#[path = "support/launcher.rs"]
mod launcher;
mod support;
mod telemetry_support;
use support::*;
use ycoding_protocol::{connection::ProtocolError, v5};
use ycoding_runtime::{LocalAuth, standard};

#[compio::test]
async fn machine_monitoring_requires_auth_and_rejects_session_scope() {
    let server = start(
        services(LocalAuth::with_password("monitoring-test"), true),
        standard().unwrap(),
    )
    .await;
    assert_eq!(
        Socket::connect(server.address(), &[]).await.err(),
        Some(401)
    );
    let mut client = Client::open(
        server.address(),
        &[("Authorization", basic("monitoring-test"))],
    )
    .await
    .unwrap();
    let result: v5::MonitoringGetResult =
        success(client.call("monitoring.get", machine(), Vec::new()).await);
    assert_eq!(result.data.scope, v5::MonitoringScope::Machine as i32);
    assert!(matches!(result.data.live.state, 1 | 2));
    assert!(result.data.live.observed_at_ms > 0);
    let later: v5::MonitoringGetResult =
        success(client.call("monitoring.get", machine(), Vec::new()).await);
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        assert!(result.data.live.rss_bytes.unwrap() > 0);
        let cpu = later.data.live.cpu_pct.unwrap();
        assert!(cpu.is_finite() && cpu >= 0.0);
    }
    assert_eq!(
        result.data.historical.availability,
        v5::MonitoringAvailability::Unavailable as i32
    );
    assert_eq!(
        result.data.provider.unwrap().availability,
        v5::MonitoringAvailability::Unavailable as i32
    );
    let tasks = result.data.tasks.unwrap();
    assert_eq!(
        tasks.availability,
        v5::MonitoringAvailability::Unavailable as i32
    );
    assert!(tasks.samples.is_none());
    let rejected = client
        .call_result("monitoring.get", session_scope("ses_other"), Vec::new())
        .await;
    assert!(matches!(rejected, Err(ProtocolError::Direction)));
    server.shutdown().await.unwrap();
}

#[test]
fn monitoring_descriptor_limits_roles_and_scope() {
    let descriptor = operation("monitoring.get");
    assert_eq!(descriptor.scope, v5::ScopeKind::Machine as i32);
    assert_eq!(descriptor.mutation, v5::MutationClass::Read as i32);
    assert_eq!(descriptor.streaming, v5::Streaming::TypedBulk as i32);
    assert_eq!(
        descriptor.roles,
        vec![
            v5::PeerRole::LocalClient as i32,
            v5::PeerRole::RemoteClient as i32,
            v5::PeerRole::Relay as i32
        ]
    );
}

#[compio::test]
async fn standalone_monitoring_reads_prepared_history_and_fences_terminal_consent() {
    use std::time::{Duration, Instant};
    use ycoding_core::ycoding_schema::parse_json;

    let root = launcher::Directory::new();
    let mut command = root.command("0.16.8", "local");
    command.env("YCODING_PASSWORD", "monitoring-fixture");
    let mut runtime = launcher::Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = parse_json(&runtime.ready()).unwrap();
    let address = launcher::string(&ready, "url")
        .strip_prefix("http://")
        .unwrap()
        .parse()
        .unwrap();
    let mut client = Client::open(address, &[("Authorization", basic("monitoring-fixture"))])
        .await
        .unwrap();
    let consent: v5::TelemetryConsentSetResult = success(
        client
            .call(
                "telemetry.consent.set",
                machine(),
                telemetry_support::consent(true, 1.0),
            )
            .await,
    );
    assert!(consent.data.enabled);
    let appended: v5::TelemetryAppendResult = success(
        client
            .call(
                "telemetry.append",
                machine(),
                telemetry_support::batch(vec![v5::TelemetrySample {
                    kind: Some(v5::telemetry_sample::Kind::Value3(
                        v5::TelemetryClientSample {
                            kind: 1,
                            at: text("2026-10-04T12:00:00.000Z"),
                            surface: 1,
                            metric: 4,
                            duration_ms: 24,
                        },
                    )),
                }]),
            )
            .await,
    );
    assert_eq!(appended.accepted, 1);
    let deadline = Instant::now() + Duration::from_secs(50);
    loop {
        let result: v5::MonitoringGetResult =
            success(client.call("monitoring.get", machine(), Vec::new()).await);
        let history = result.data.historical;
        assert_eq!(result.data.live.state, v5::MonitoringState::Healthy as i32);
        if let Some(row) = history
            .rows
            .iter()
            .find(|row| units(&row.metric) == "tui_render")
            && history.rows.iter().any(|row| row.generated_at_ms.is_none())
        {
            assert_eq!(
                history.availability,
                v5::MonitoringAvailability::Fresh as i32
            );
            assert_eq!(units(&history.version.unwrap()), "0.16.8");
            assert!(history.runtime_generation.unwrap() > 0);
            let window_start = history.window_start_ms.unwrap();
            let published = history.generated_at_ms.unwrap();
            let operational_rows = history
                .rows
                .iter()
                .filter(|row| row.generated_at_ms.is_none());
            for metric in operational_rows {
                assert!(metric.samples > 0);
                assert!((window_start..=published).contains(&metric.last_observed_at_ms.unwrap()));
            }
            assert_eq!(row.samples, 1);
            assert_eq!(row.mean, 24.0);
            assert!(row.generated_at_ms.unwrap() >= row.window_start_ms.unwrap());
            let provider = result.data.provider.unwrap();
            assert_eq!(
                provider.availability,
                v5::MonitoringAvailability::Fresh as i32
            );
            assert_eq!(provider.samples, Some(0));
            assert!(provider.first_token_p95_ms.is_none());
            let tasks = result.data.tasks.unwrap();
            assert_eq!(tasks.availability, v5::MonitoringAvailability::Fresh as i32);
            assert_eq!(tasks.samples, Some(0));
            assert_eq!(tasks.unknown, Some(0));
            assert!(tasks.generated_at_ms.unwrap() >= tasks.window_start_ms.unwrap());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "prepared rendering and operational samples did not both become available (historical state {})",
            history.availability
        );
        compio::time::sleep(Duration::from_millis(250)).await;
    }
    let consent: v5::TelemetryConsentSetResult = success(
        client
            .call(
                "telemetry.consent.set",
                machine(),
                telemetry_support::consent(false, 1.0),
            )
            .await,
    );
    assert!(!consent.data.enabled);
    let after: v5::MonitoringGetResult =
        success(client.call("monitoring.get", machine(), Vec::new()).await);
    assert!(
        after
            .data
            .historical
            .rows
            .iter()
            .all(|row| units(&row.metric) != "tui_render")
    );
    assert_eq!(after.data.live.state, v5::MonitoringState::Healthy as i32);
    let hidden: v5::TelemetryListResult = success(
        client
            .call(
                "telemetry.list",
                machine(),
                telemetry_support::query(None, None),
            )
            .await,
    );
    assert!(hidden.data.data.items.is_empty());
    drop(client);
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
}
