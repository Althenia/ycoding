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
        "ycoding-quota-manual-{}-{}",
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
        let store = quota_support::store(73);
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

impl Harness {
    fn press(&self, owner: &str) {
        self.service.request_refresh(&location(owner), 1).unwrap();
    }

    fn card(&self, owner: &str) -> (String, String) {
        let publication = self
            .service
            .read_prepared(&location(owner), 1)
            .unwrap()
            .unwrap();
        let card = publication
            .providers
            .iter()
            .find(|snapshot| snapshot.provider_id.0.as_str() == Some("openai"))
            .unwrap();
        (
            card.status.as_str().unwrap().to_owned(),
            card.message
                .as_ref()
                .and_then(|message| message.as_str())
                .unwrap_or_default()
                .to_owned(),
        )
    }

    async fn failed_twice() -> Self {
        let harness = Self::new("{}").await;
        harness.endpoint.reply(TOKEN, Reply::Status(500, ""));
        assert_eq!(harness.at(0, &["/card"]).await, 1);
        assert_eq!(harness.at(300, &["/card"]).await, 2);
        assert_eq!(harness.at(400, &["/card"]).await, 2);
        harness
    }
}

#[compio::test]
async fn retry_during_the_wait_checks_the_provider_once_and_shows_the_result() {
    let harness = Harness::failed_twice().await;
    harness.endpoint.reply(TOKEN, Reply::Used(10));
    harness.press("/card");
    assert_eq!(harness.at(400, &["/card"]).await, 3);
    assert_eq!(harness.card("/card").0, "available");
    assert_eq!(harness.at(401, &["/card"]).await, 3);
    assert_eq!(
        harness.at(700, &["/card"]).await,
        4,
        "success resets the schedule"
    );
    harness.close().await;
}

#[compio::test]
async fn repeated_presses_join_the_running_check_and_wait_ten_seconds() {
    let harness = Harness::failed_twice().await;
    harness.endpoint.reply(TOKEN, Reply::Hold);
    harness.press("/card");
    assert_eq!(harness.at(400, &["/card"]).await, 3);
    harness.press("/card");
    assert_eq!(harness.at(401, &["/card"]).await, 3);
    harness.endpoint.release(TOKEN);
    settle().await;
    harness.endpoint.reply(TOKEN, Reply::Status(500, ""));
    harness.press("/card");
    assert_eq!(harness.at(405, &["/card"]).await, 3);
    harness.press("/card");
    assert_eq!(harness.at(411, &["/card"]).await, 4);
    harness.close().await;
}

#[compio::test]
async fn a_failed_retry_leaves_the_automatic_schedule_and_doubling_alone() {
    let harness = Harness::failed_twice().await;
    harness.press("/card");
    assert_eq!(harness.at(400, &["/card"]).await, 3);
    assert_eq!(harness.at(899, &["/card"]).await, 3);
    assert_eq!(harness.at(900, &["/card"]).await, 4);
    assert_eq!(harness.at(2099, &["/card"]).await, 4);
    assert_eq!(harness.at(2100, &["/card"]).await, 5);
    harness.close().await;
}

#[compio::test]
async fn a_wait_named_by_the_provider_is_respected_and_shown() {
    let harness = Harness::new("{}").await;
    harness
        .endpoint
        .reply(TOKEN, Reply::Status(429, "Retry-After: 1200\r\n"));
    assert_eq!(harness.at(0, &["/card"]).await, 1);
    harness.press("/card");
    assert_eq!(harness.at(400, &["/card"]).await, 1);
    let message = harness.card("/card").1;
    assert!(message.contains("Next check at "), "{message}");
    assert_eq!(harness.at(1201, &["/card"]).await, 2);
    harness.close().await;
}

fn retry_after(value: &str) -> Reply {
    Reply::Status(
        429,
        Box::leak(format!("Retry-After: {value}\r\n").into_boxed_str()),
    )
}

#[compio::test]
async fn a_named_wait_shows_on_the_right_account_of_two() {
    let store = quota_support::store(74);
    let credentials = credential::Service::new(store.client());
    account(&credentials, "cred_one", "One", "tok-one").await;
    account(&credentials, "cred_two", "Two", "tok-two").await;
    let endpoint = Endpoint::start().await;
    endpoint.reply("tok-one", retry_after("1200"));
    let service = quota::Service::new(credentials, endpoint.endpoints()).unwrap();
    let views = usage_view::Service::new(store::Service::new(store.client()), None);
    let card = location("/card");
    for _ in 0..2 {
        let _ = service
            .publish(
                &views,
                &card,
                1,
                &[provider::Id("openai".into())],
                NonNegativeInt::new(NOW).unwrap(),
            )
            .await
            .unwrap();
        settle().await;
    }
    let publication = service.read_prepared(&card, 1).unwrap().unwrap();
    let waiting = publication
        .providers
        .iter()
        .filter(|snapshot| {
            snapshot.message.as_ref().is_some_and(|message| {
                message
                    .as_str()
                    .unwrap_or_default()
                    .contains("Next check at ")
            })
        })
        .count();
    assert_eq!(waiting, 1, "{:?}", publication.providers);
    service.shutdown().await.unwrap();
    endpoint.close().await;
}

#[compio::test]
async fn a_second_location_falling_due_during_a_manual_check_counts_one_failure() {
    let harness = Harness::failed_twice().await;
    harness.endpoint.reply(TOKEN, Reply::Hold);
    harness.press("/card");
    assert_eq!(harness.at(880, &["/card"]).await, 3);
    assert_eq!(harness.at(900, &["/other"]).await, 3);
    harness.endpoint.release_with(TOKEN, Reply::Status(500, ""));
    settle().await;
    assert_eq!(harness.at(2000, &["/card"]).await, 3);
    assert_eq!(harness.at(2101, &["/card"]).await, 4);
    harness.close().await;
}

#[compio::test]
async fn a_date_form_wait_is_respected() {
    let harness = Harness::new("{}").await;
    let until = chrono::Utc::now() + chrono::Duration::seconds(3600);
    harness.endpoint.reply(
        TOKEN,
        retry_after(&until.format("%a, %d %b %Y %H:%M:%S GMT").to_string()),
    );
    assert_eq!(harness.at(0, &["/card"]).await, 1);
    assert_eq!(harness.at(3000, &["/card"]).await, 1);
    assert_eq!(harness.at(3700, &["/card"]).await, 2);
    harness.close().await;
}

#[compio::test]
async fn a_wait_is_capped_at_a_day_and_names_the_day() {
    let harness = Harness::new("{}").await;
    harness.endpoint.reply(TOKEN, retry_after("9999999"));
    assert_eq!(harness.at(0, &["/card"]).await, 1);
    let message = harness.card("/card").1;
    assert!(message.contains(" Jan "), "{message}");
    assert_eq!(harness.at(86_000, &["/card"]).await, 1);
    assert_eq!(harness.at(86_401, &["/card"]).await, 2);
    harness.close().await;
}

#[compio::test]
async fn a_negative_wait_is_ignored() {
    let harness = Harness::new("{}").await;
    harness.endpoint.reply(TOKEN, retry_after("-5"));
    assert_eq!(harness.at(0, &["/card"]).await, 1);
    assert_eq!(harness.at(300, &["/card"]).await, 2);
    harness.close().await;
}

#[cfg(unix)]
#[compio::test]
async fn a_press_calls_neither_local_source_again_within_ten_seconds() {
    use std::os::unix::fs::PermissionsExt;
    use ycoding_core::tools::builtin::antigravity::CatalogSource;
    let root = std::env::temp_dir().join(format!("ycoding-quota-aux-{}", std::process::id()));
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let agy_calls = root.join("agy-calls");
    let codex_calls = root.join("codex-calls");
    std::fs::write(
        bin.join("agy"),
        format!(
            "#!/bin/sh\necho x >> '{}'\nprintf '%s' '{{\"status\":\"success\",\"command\":{{\"data\":{{\"description\":\"Quota\",\"groups\":[{{\"name\":\"Models\",\"buckets\":[{{\"id\":\"w\",\"name\":\"Model\",\"window\":\"weekly\",\"remaining_fraction\":0.5}}]}}]}}}}}}'\n",
            agy_calls.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(bin.join("agy"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let codex = bin.join("codex");
    std::fs::write(
        &codex,
        format!(
            "#!/bin/sh\necho x >> '{}'\nwhile read line; do case \"$line\" in *'\"initialize\"'*) id=${{line#*'\"id\":'}}; echo \"{{\\\"id\\\":${{id%%[,}}]*}},\\\"result\\\":{{}}}}\";; *'\"id\"'*) id=${{line#*'\"id\":'}}; echo \"{{\\\"id\\\":${{id%%[,}}]*}},\\\"result\\\":{{\\\"primary\\\":{{\\\"usedPercent\\\":0}}}}}}\";; esac; done\n",
            codex_calls.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = quota_support::store(75);
    let credentials = credential::Service::new(store.client());
    account(&credentials, "cred_only", "Only", TOKEN).await;
    let endpoint = Endpoint::start().await;
    let base = Instant::now();
    let offset = Arc::new(AtomicU64::new(0));
    let clock = offset.clone();
    let service = quota::Service::new(credentials, endpoint.endpoints())
        .unwrap()
        .with_configuration(&configured(&format!(
            r#"{{"provider_usage":{{"codex_app_server":{{"command":"{}"}}}}}}"#,
            codex.display()
        )))
        .unwrap()
        .with_antigravity(CatalogSource::local(
            bin.clone().into_os_string(),
            Some(root.clone()),
        ))
        .with_clock(Arc::new(move || {
            base + Duration::from_secs(clock.load(Ordering::SeqCst))
        }));
    let views = usage_view::Service::new(store::Service::new(store.client()), None);
    let card = location("/card");
    let providers = [
        provider::Id("antigravity".into()),
        provider::Id("openai".into()),
    ];
    let count = |path: &std::path::Path| {
        std::fs::read_to_string(path).map_or(0, |text| text.lines().count())
    };
    let mut seen = Vec::new();
    for (second, press) in [(0, false), (300, false), (305, true), (311, true)] {
        offset.store(second, Ordering::SeqCst);
        if press {
            service.request_refresh(&card, 1).unwrap();
        }
        service
            .publish(
                &views,
                &card,
                1,
                &providers,
                NonNegativeInt::new(NOW + second as i64 * 1_000).unwrap(),
            )
            .await
            .unwrap();
        ycoding_core::exec::sleep(Duration::from_millis(600)).await;
        seen.push((count(&agy_calls), count(&codex_calls)));
    }
    assert_eq!(seen, [(1, 1), (2, 2), (2, 2), (3, 3)]);
    service.shutdown().await.unwrap();
    endpoint.close().await;
    std::fs::remove_dir_all(root).unwrap();
}
