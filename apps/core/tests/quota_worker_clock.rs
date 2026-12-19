use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_core::{
    resources::{
        config::{Configuration, LoadOptions, Roots},
        credential,
        model::quota,
    },
    session::store,
    usage_view,
};
use ycoding_schema::{provider, schema::NonNegativeInt};

#[allow(dead_code)]
#[path = "quota_support/mod.rs"]
mod quota_support;

use quota_support::{Endpoint, Reply, account, location, settle};

const NOW: i64 = 1_800_000_000_000;
const TOKEN: &str = "tok-only";

struct Harness {
    endpoint: Endpoint,
    service: quota::Service,
    views: usage_view::Service,
    offset: Arc<AtomicU64>,
    wall_shift: i64,
    _store: ycoding_store::Store,
}

fn configured(content: &str) -> Configuration {
    let home = std::env::temp_dir().join(format!(
        "ycoding-quota-clock-{}-{}",
        std::process::id(),
        next_home()
    ));
    let roots = Roots::development(&home).unwrap();
    std::fs::create_dir_all(&roots.config).unwrap();
    std::fs::write(roots.config.join("ycoding.jsonc"), content).unwrap();
    let configuration = Configuration::load(LoadOptions {
        directory: roots.home.clone(),
        roots,
        project: false,
        file: None,
        content: None,
        env: BTreeMap::new(),
    })
    .unwrap();
    std::fs::remove_dir_all(home).unwrap();
    configuration
}

fn next_home() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Harness {
    async fn new(configuration: &str) -> Self {
        let store = quota_support::store(71);
        let credentials = credential::Service::new(store.client());
        account(&credentials, "cred_only", "Only", TOKEN).await;
        let endpoint = Endpoint::start().await;
        let base = Instant::now();
        let offset = Arc::new(AtomicU64::new(0));
        let clock = offset.clone();
        let service = quota::Service::new(credentials, endpoint.endpoints())
            .unwrap()
            .with_configuration(&configured(configuration))
            .unwrap()
            .with_clock(Arc::new(move || {
                base + Duration::from_secs(clock.load(Ordering::SeqCst))
            }));
        let views = usage_view::Service::new(store::Service::new(store.client()), None);
        Self {
            endpoint,
            service,
            views,
            offset,
            wall_shift: 0,
            _store: store,
        }
    }

    async fn at(&self, seconds: u64, owners: &[&str]) -> usize {
        self.offset.store(seconds, Ordering::SeqCst);
        let now = NOW + self.wall_shift + seconds as i64 * 1_000;
        for owner in owners {
            let published = ycoding_core::exec::timeout(
                Duration::from_millis(300),
                self.service.publish(
                    &self.views,
                    &location(owner),
                    1,
                    &[provider::Id("openai".into())],
                    NonNegativeInt::new(now).unwrap(),
                ),
            )
            .await;
            assert!(published.is_err() || published.unwrap().is_ok());
        }
        settle().await;
        for owner in owners {
            for _ in 0..3 {
                let _ = self.service.read_prepared(&location(owner), 1);
            }
        }
        self.endpoint.calls(TOKEN)
    }

    async fn close(self) {
        self.service.shutdown().await.unwrap();
        self.endpoint.close().await;
    }
}

#[compio::test]
async fn default_interval_checks_at_zero_three_hundred_and_six_hundred_seconds() {
    let harness = Harness::new("{}").await;
    assert_eq!(harness.service.refresh_interval(), Duration::from_secs(300));
    for (second, calls) in [
        (0, 1),
        (1, 1),
        (299, 1),
        (300, 2),
        (301, 2),
        (599, 2),
        (600, 3),
    ] {
        assert_eq!(
            harness.at(second, &["/zero-clients"]).await,
            calls,
            "at {second}s"
        );
    }
    harness.close().await;
}

#[compio::test]
async fn multiple_owners_and_readers_share_one_check_per_deadline() {
    let harness = Harness::new("{}").await;
    let owners = ["/client-one", "/client-two", "/client-three"];
    for (second, calls) in [(0, 1), (150, 1), (299, 1), (300, 2), (600, 3)] {
        assert_eq!(harness.at(second, &owners).await, calls, "at {second}s");
    }
    harness.close().await;
}

#[compio::test]
async fn configured_interval_from_the_global_file_checks_at_zero_one_twenty_and_two_forty() {
    let harness = Harness::new(r#"{"provider_usage":{"refresh_interval_seconds":120}}"#).await;
    assert_eq!(harness.service.refresh_interval(), Duration::from_secs(120));
    for (second, calls) in [(0, 1), (119, 1), (120, 2), (239, 2), (240, 3)] {
        assert_eq!(
            harness.at(second, &["/configured"]).await,
            calls,
            "at {second}s"
        );
    }
    harness.close().await;
}

#[compio::test]
async fn invalid_configured_intervals_fall_back_to_five_minutes() {
    for value in ["0", "86401", "1.5", "-5", r#""300""#, "null"] {
        let configuration = configured(&format!(
            r#"{{"provider_usage":{{"refresh_interval_seconds":{value}}}}}"#
        ));
        let store = quota_support::store(72);
        let service = quota::Service::new(
            credential::Service::new(store.client()),
            quota::Endpoints::default(),
        )
        .unwrap()
        .with_configuration(&configuration)
        .unwrap();
        assert_eq!(
            service.refresh_interval(),
            Duration::from_secs(300),
            "{value}"
        );
        service.shutdown().await.unwrap();
    }
}

#[compio::test]
async fn a_slow_check_does_not_shift_the_schedule() {
    let harness = Harness::new("{}").await;
    harness.endpoint.reply(TOKEN, Reply::Hold);
    assert_eq!(harness.at(0, &["/slow"]).await, 1);
    assert_eq!(
        harness.at(250, &["/slow"]).await,
        1,
        "held check is not repeated"
    );
    harness.endpoint.release(TOKEN);
    assert_eq!(harness.at(299, &["/slow"]).await, 1);
    assert_eq!(harness.at(300, &["/slow"]).await, 2);
    harness.close().await;
}

#[compio::test]
async fn waking_after_sleep_checks_once_and_skips_missed_deadlines() {
    let harness = Harness::new("{}").await;
    assert_eq!(harness.at(0, &["/sleep"]).await, 1);
    assert_eq!(harness.at(1_000, &["/sleep"]).await, 2);
    assert_eq!(harness.at(1_001, &["/sleep"]).await, 2);
    assert_eq!(harness.at(1_199, &["/sleep"]).await, 2);
    assert_eq!(harness.at(1_200, &["/sleep"]).await, 3);
    harness.close().await;
}

#[compio::test]
async fn wall_clock_changes_do_not_move_monotonic_deadlines() {
    let mut harness = Harness::new("{}").await;
    assert_eq!(harness.at(0, &["/wall"]).await, 1);
    harness.wall_shift = -86_400_000;
    assert_eq!(harness.at(299, &["/wall"]).await, 1);
    assert_eq!(harness.at(300, &["/wall"]).await, 2);
    harness.wall_shift = 86_400_000;
    assert_eq!(harness.at(301, &["/wall"]).await, 2);
    assert_eq!(harness.at(600, &["/wall"]).await, 3);
    harness.close().await;
}

#[compio::test]
async fn provider_retry_deadlines_and_failures_are_respected() {
    let harness = Harness::new("{}").await;
    harness.endpoint.reply(TOKEN, Reply::Status(500, ""));
    assert_eq!(harness.at(0, &["/failure"]).await, 1);
    assert_eq!(
        harness.at(30, &["/failure"]).await,
        1,
        "a failure is not retried early"
    );
    harness
        .endpoint
        .reply(TOKEN, Reply::Status(429, "Retry-After: 900\r\n"));
    assert_eq!(harness.at(300, &["/failure"]).await, 2);
    harness.endpoint.reply(TOKEN, Reply::Used(5));
    assert_eq!(
        harness.at(600, &["/failure"]).await,
        2,
        "retry deadline holds"
    );
    assert_eq!(
        harness.at(900, &["/failure"]).await,
        2,
        "retry deadline holds"
    );
    assert_eq!(harness.at(1_201, &["/failure"]).await, 3);
    harness.close().await;
}

#[compio::test]
async fn retiring_owners_cancels_in_flight_checks_and_rejects_late_results() {
    let harness = Harness::new("{}").await;
    harness.endpoint.reply(TOKEN, Reply::Hold);
    assert_eq!(harness.at(0, &["/retired"]).await, 1);
    harness.service.retain_publications(&[]);
    let started = Instant::now();
    while harness.endpoint.closed() == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "retired check must close its connection"
        );
        ycoding_core::exec::sleep(Duration::from_millis(20)).await;
    }
    harness.endpoint.release(TOKEN);
    settle().await;
    assert!(
        harness.service.next_check().is_none(),
        "no timer outlives its owner"
    );
    assert_eq!(harness.endpoint.calls(TOKEN), 1);
    harness.close().await;
}

#[compio::test]
async fn a_restarted_service_checks_at_once() {
    let first = Harness::new("{}").await;
    assert_eq!(first.at(0, &["/restart"]).await, 1);
    first.close().await;
    let second = Harness::new("{}").await;
    assert_eq!(second.at(0, &["/restart"]).await, 1);
    assert_eq!(second.at(299, &["/restart"]).await, 1);
    second.close().await;
}

#[compio::test]
async fn consecutive_failures_back_off_exponentially_and_reset_on_recovery() {
    let harness = Harness::new(r#"{"provider_usage":{"refresh_interval_seconds":60}}"#).await;
    harness.endpoint.reply(TOKEN, Reply::Status(500, ""));
    assert_eq!(harness.at(0, &["/backoff"]).await, 1);
    assert_eq!(harness.at(59, &["/backoff"]).await, 1);
    assert_eq!(harness.at(60, &["/backoff"]).await, 2);
    assert_eq!(
        harness.at(120, &["/backoff"]).await,
        2,
        "second failure must back off to 120s"
    );
    assert_eq!(harness.at(179, &["/backoff"]).await, 2);
    assert_eq!(harness.at(180, &["/backoff"]).await, 3);
    assert_eq!(
        harness.at(300, &["/backoff"]).await,
        3,
        "third failure must back off to 240s"
    );
    harness.endpoint.reply(TOKEN, Reply::Used(7));
    assert_eq!(harness.at(420, &["/backoff"]).await, 4);
    assert_eq!(
        harness.at(480, &["/backoff"]).await,
        5,
        "recovery must restore configured interval"
    );
    harness.close().await;
}

#[compio::test]
async fn last_good_snapshot_is_retained_while_backing_off_on_consecutive_errors() {
    let harness = Harness::new(r#"{"provider_usage":{"refresh_interval_seconds":60}}"#).await;
    harness.endpoint.reply(TOKEN, Reply::Used(12));
    assert_eq!(harness.at(0, &["/last-good"]).await, 1);
    let initial = harness
        .service
        .read_prepared(&location("/last-good"), 1)
        .unwrap()
        .unwrap();
    assert_eq!(initial.providers[0].status.as_str(), Some("available"));
    assert_eq!(initial.providers[0].windows[0].used, Some(12.0));

    harness.endpoint.reply(TOKEN, Reply::Status(500, ""));
    assert_eq!(harness.at(60, &["/last-good"]).await, 2);
    let first_stale = harness
        .service
        .read_prepared(&location("/last-good"), 1)
        .unwrap()
        .unwrap();
    assert_eq!(first_stale.providers[0].status.as_str(), Some("stale"));
    assert_eq!(first_stale.providers[0].windows[0].used, Some(12.0));

    assert_eq!(harness.at(120, &["/last-good"]).await, 3);
    assert_eq!(harness.at(180, &["/last-good"]).await, 3);
    let second_stale = harness
        .service
        .read_prepared(&location("/last-good"), 1)
        .unwrap()
        .unwrap();
    assert_eq!(second_stale.providers[0].status.as_str(), Some("stale"));
    assert_eq!(second_stale.providers[0].windows[0].used, Some(12.0));
    harness.close().await;
}

#[compio::test]
async fn reloading_shorter_interval_updates_clones_and_checks_overdue_slot_immediately() {
    let harness = Harness::new("{}").await;
    let clone = harness.service.clone();
    assert_eq!(harness.at(0, &["/reload-short"]).await, 1);
    assert_eq!(harness.at(100, &["/reload-short"]).await, 1);

    let shorter = configured(r#"{"provider_usage":{"refresh_interval_seconds":60}}"#);
    assert!(harness.service.reload_configuration(&shorter));
    assert_eq!(clone.refresh_interval(), Duration::from_secs(60));
    assert!(!harness.service.reload_configuration(&shorter));

    assert_eq!(harness.at(100, &["/reload-short"]).await, 2);
    assert_eq!(harness.at(159, &["/reload-short"]).await, 2);
    assert_eq!(harness.at(160, &["/reload-short"]).await, 3);
    harness.close().await;
}

#[compio::test]
async fn reloading_longer_and_invalid_intervals_preserve_retry_after_and_fall_back_to_default() {
    let harness = Harness::new(r#"{"provider_usage":{"refresh_interval_seconds":60}}"#).await;
    assert_eq!(harness.at(0, &["/reload-long"]).await, 1);
    let longer = configured(r#"{"provider_usage":{"refresh_interval_seconds":240}}"#);
    assert!(harness.service.reload_configuration(&longer));
    assert_eq!(harness.at(60, &["/reload-long"]).await, 1);
    assert_eq!(harness.at(239, &["/reload-long"]).await, 1);

    harness
        .endpoint
        .reply(TOKEN, Reply::Status(429, "Retry-After: 900\r\n"));
    assert_eq!(harness.at(240, &["/reload-long"]).await, 2);

    let shorter = configured(r#"{"provider_usage":{"refresh_interval_seconds":30}}"#);
    assert!(harness.service.reload_configuration(&shorter));
    assert_eq!(
        harness.at(300, &["/reload-long"]).await,
        2,
        "shorter reload must preserve active Retry-After"
    );
    assert_eq!(harness.at(1_139, &["/reload-long"]).await, 2);
    harness.endpoint.reply(TOKEN, Reply::Used(9));
    assert_eq!(harness.at(1_141, &["/reload-long"]).await, 3);

    let invalid = configured(r#"{"provider_usage":{"refresh_interval_seconds":0}}"#);
    assert!(harness.service.reload_configuration(&invalid));
    assert_eq!(harness.service.refresh_interval(), Duration::from_secs(300));
    harness.close().await;
}
