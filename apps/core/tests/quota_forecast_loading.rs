use compio::{
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
};
use maitake_sync::WaitQueue;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::resources::{
    config::{Configuration, LoadOptions, Roots},
    credential,
    model::quota::{Endpoints, Service},
};
use ycoding_schema::{
    DomainEncode, JsonObject, JsonValue, LosslessString, provider, schema::NonNegativeInt,
    usage_forecast,
};
use ycoding_store::{Metadata, Options, Store, native, resources};

#[path = "report_support/prepared.rs"]
mod prepared_support;
mod report_support;

const MINUTE: i64 = 60_000;
const ORIGIN: i64 = 1_800_000_000_000;

struct Provider {
    endpoint: String,
    calls: Arc<AtomicUsize>,
    hold: Arc<AtomicBool>,
    fail: Arc<AtomicBool>,
    entered: Arc<WaitQueue>,
    release: Arc<WaitQueue>,
    server: ycoding_core::exec::TaskHandle<()>,
}

impl Provider {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::<AtomicUsize>::default();
        let hold = Arc::<AtomicBool>::default();
        let fail = Arc::<AtomicBool>::default();
        let entered = Arc::new(WaitQueue::new());
        let release = Arc::new(WaitQueue::new());
        let server = {
            let calls = calls.clone();
            let hold = hold.clone();
            let fail = fail.clone();
            let entered = entered.clone();
            let release = release.clone();
            ycoding_core::exec::spawn_local(async move {
                loop {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let (size, bytes) = socket.read(Vec::with_capacity(4096)).await.unwrap();
                    let request = String::from_utf8(bytes[..size].to_vec()).unwrap();
                    calls.fetch_add(1, Ordering::SeqCst);
                    let (status, body) = if request.starts_with("GET /key ") {
                        if hold.swap(false, Ordering::SeqCst) {
                            entered.wake();
                            let _ = release.wait().await;
                        }
                        if fail.load(Ordering::SeqCst) {
                            (500, "{}")
                        } else {
                            (200, r#"{"data":{"limit":10,"limit_remaining":9}}"#)
                        }
                    } else {
                        (403, "{}")
                    };
                    socket
                        .write_all(
                            format!(
                                "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .into_bytes(),
                        )
                        .await
                        .0
                        .unwrap();
                }
            })
        };
        Self {
            endpoint,
            calls,
            hold,
            fail,
            entered,
            release,
            server,
        }
    }

    async fn shutdown(mut self) {
        self.server.abort();
        assert!(self.server.await.unwrap_err().is_cancelled());
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

struct Harness {
    _reports: report_support::Reports,
    views: ycoding_core::usage_view::Service,
    _store: Store,
    credentials: credential::Service,
    usage: Service,
    provider: Provider,
    openrouter: provider::Id,
}

impl Harness {
    async fn start() -> Self {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([32; 16], 1),
        )
        .unwrap();
        let credentials = credential::Service::new(store.client());
        credentials
            .create(
                "forecast-key".into(),
                "openrouter".into(),
                None,
                secret("synthetic-forecast-key"),
                0,
            )
            .await
            .unwrap();
        let provider = Provider::start().await;
        let usage = Service::new(
            credentials.clone(),
            Endpoints(BTreeMap::from([(
                "openrouter".into(),
                provider.endpoint.clone(),
            )])),
        )
        .unwrap()
        .with_store(store.client());
        let reports = report_support::start(store.client());
        let views = ycoding_core::usage_view::Service::new(
            ycoding_core::session::store::Service::new(store.client()),
            None,
        );
        prepared_support::publish(&store.client(), &views);
        Self {
            _reports: reports,
            views,
            _store: store,
            credentials,
            usage,
            provider,
            openrouter: provider::Id("openrouter".into()),
        }
    }

    async fn shutdown(self) {
        self.usage.shutdown().await.unwrap();
        self.provider.shutdown().await;
    }

    async fn refresh(&self, at: i64) -> ycoding_schema::provider_usage::Snapshot {
        self.usage
            .get(self.openrouter.clone(), None, true, ORIGIN + at)
            .await
    }

    async fn stage(&self, providers: &[provider::Id], at: i64) {
        assert!(
            ycoding_core::exec::timeout(
                Duration::from_secs(5),
                self.usage.publish(
                    &self.views,
                    &location(),
                    0,
                    providers,
                    NonNegativeInt::new(ORIGIN + at).unwrap()
                )
            )
            .await
            .expect("quota publication did not settle")
            .unwrap()
        );
    }

    fn forecast(&self) -> usage_forecast::Info {
        self.usage
            .prepared(&location(), 0)
            .unwrap()
            .unwrap()
            .backend
            .clone()
    }
}

fn location() -> ycoding_schema::location::Ref {
    use ycoding_schema::DomainDecode;
    ycoding_schema::location::Ref::decode(
        &ycoding_schema::parse_json(r#"{"directory":"/synthetic"}"#).unwrap(),
    )
    .unwrap()
}

fn secret(key: &str) -> resources::Secret {
    resources::Secret::new(
        ycoding_schema::credential::Value::Key(ycoding_schema::credential::Key {
            key: key.into(),
            metadata: None,
        })
        .encode(),
    )
    .unwrap()
}

fn quotas(forecast: &usage_forecast::Info) -> &[usage_forecast::Quota] {
    forecast.quotas.as_deref().unwrap()
}

#[compio::test]
async fn a_cold_forecast_makes_no_provider_request() {
    let harness = Harness::start().await;
    assert!(harness.usage.prepared(&location(), 0).unwrap().is_none());
    harness.stage(&[], 0).await;
    let forecast = harness.forecast();
    assert!(quotas(&forecast).is_empty());
    assert_eq!(harness.provider.calls(), 0);
    harness.shutdown().await;
}

#[compio::test]
async fn unreported_profiles_keep_both_location_publications_current() {
    use ycoding_schema::DomainDecode;

    let harness = Harness::start().await;
    for label in ["Alpha", "Beta"] {
        harness
            .credentials
            .create(
                format!("unreported-{label}").as_str().into(),
                "fixture-unreported".into(),
                Some(label.into()),
                secret("synthetic-unreported-key"),
                0,
            )
            .await
            .unwrap();
    }
    prepared_support::publish(&harness._store.client(), &harness.views);
    let locations = [
        location(),
        ycoding_schema::location::Ref::decode(
            &ycoding_schema::parse_json(r#"{"directory":"/synthetic/other"}"#).unwrap(),
        )
        .unwrap(),
    ];
    for reference in &locations {
        assert!(
            harness
                .usage
                .publish(
                    &harness.views,
                    reference,
                    0,
                    &[provider::Id("fixture-unreported".into())],
                    NonNegativeInt::new(ORIGIN).unwrap(),
                )
                .await
                .unwrap()
        );
    }
    for reference in &locations {
        let publication = harness.usage.prepared(reference, 0).unwrap().unwrap();
        assert_eq!(
            publication
                .providers
                .iter()
                .map(|snapshot| snapshot.profile.as_ref().and_then(LosslessString::as_str))
                .collect::<Vec<_>>(),
            vec![Some("Alpha"), Some("Beta")]
        );
        assert!(publication.providers.iter().all(|snapshot| {
            snapshot.provider_id == provider::Id("fixture-unreported".into())
                && snapshot.status == "unsupported".into()
                && snapshot.windows.is_empty()
        }));
    }
    assert_eq!(harness.provider.calls(), 0);
    harness.shutdown().await;
}

#[compio::test]
async fn an_expired_cache_forecasts_from_the_last_snapshot_without_a_new_request() {
    let harness = Harness::start().await;
    harness.refresh(0).await;
    harness
        .stage(std::slice::from_ref(&harness.openrouter), 0)
        .await;
    assert_eq!(harness.provider.calls(), 2);
    harness
        .stage(std::slice::from_ref(&harness.openrouter), 10 * MINUTE)
        .await;
    let forecast = harness.forecast();
    let quota = &quotas(&forecast)[0];
    assert_eq!(quota.window_id, "key".into());
    assert_eq!(quota.updated_at.get(), ORIGIN);
    assert_eq!(harness.provider.calls(), 2);
    harness.shutdown().await;
}

#[compio::test]
async fn a_warm_forecast_does_not_wait_for_a_held_refresh() {
    let harness = Harness::start().await;
    harness.refresh(0).await;
    harness
        .stage(std::slice::from_ref(&harness.openrouter), 0)
        .await;
    harness.provider.hold.store(true, Ordering::SeqCst);
    let refreshing = {
        let usage = harness.usage.clone();
        let openrouter = harness.openrouter.clone();
        ycoding_core::exec::spawn(async move {
            usage
                .get(openrouter, None, true, ORIGIN + 10 * MINUTE)
                .await
        })
    };
    let _ = harness.provider.entered.wait().await;
    assert_eq!(harness.provider.calls(), 3);
    harness
        .stage(std::slice::from_ref(&harness.openrouter), 10 * MINUTE)
        .await;
    let forecast = harness.forecast();
    let quota = &quotas(&forecast)[0];
    assert_eq!(quota.window_id, "key".into());
    assert_eq!(quota.updated_at.get(), ORIGIN);
    assert_eq!(harness.provider.calls(), 3);
    harness.provider.release.wake();
    let refreshed = refreshing.await.unwrap();
    assert_eq!(refreshed.updated_at.get(), ORIGIN + 10 * MINUTE);
    harness.shutdown().await;
}

#[compio::test]
async fn a_cold_forecast_does_not_join_a_held_refresh() {
    let harness = Harness::start().await;
    harness.stage(&[], 0).await;
    harness.provider.hold.store(true, Ordering::SeqCst);
    let refreshing = {
        let usage = harness.usage.clone();
        let openrouter = harness.openrouter.clone();
        ycoding_core::exec::spawn(async move { usage.get(openrouter, None, true, ORIGIN).await })
    };
    let _ = harness.provider.entered.wait().await;
    let forecast = harness.forecast();
    assert!(quotas(&forecast).is_empty());
    assert_eq!(harness.provider.calls(), 1);
    harness.provider.release.wake();
    assert_eq!(refreshing.await.unwrap().status, "available".into());
    harness.shutdown().await;
}

#[compio::test]
async fn a_rotated_or_replaced_credential_omits_the_previous_cached_quota() {
    let harness = Harness::start().await;
    harness.refresh(0).await;
    harness
        .stage(std::slice::from_ref(&harness.openrouter), 0)
        .await;
    assert_eq!(harness.provider.calls(), 2);
    let previous = harness
        .credentials
        .list(&LosslessString::from("openrouter"))
        .unwrap()
        .remove(0);
    harness
        .credentials
        .update(
            previous.id().clone(),
            None,
            Some(secret("synthetic-rotated-key")),
            ORIGIN + MINUTE,
        )
        .await
        .unwrap();
    assert!(harness.usage.prepared(&location(), 0).unwrap().is_none());
    harness.stage(&[], 2 * MINUTE).await;
    assert!(quotas(&harness.forecast()).is_empty());
    harness
        .credentials
        .remove(previous.id().clone(), ORIGIN + 3 * MINUTE)
        .await
        .unwrap();
    harness
        .credentials
        .create(
            "replacement-key".into(),
            "openrouter".into(),
            None,
            secret("synthetic-replacement-key"),
            ORIGIN + 3 * MINUTE,
        )
        .await
        .unwrap();
    assert!(harness.usage.prepared(&location(), 0).unwrap().is_none());
    harness.stage(&[], 4 * MINUTE).await;
    assert!(quotas(&harness.forecast()).is_empty());
    assert_eq!(harness.provider.calls(), 2);
    harness.shutdown().await;
}

#[compio::test]
async fn a_forecast_does_not_retry_a_failed_initial_load() {
    let harness = Harness::start().await;
    harness.provider.fail.store(true, Ordering::SeqCst);
    assert_eq!(harness.refresh(0).await.status, "error".into());
    assert_eq!(harness.provider.calls(), 1);
    harness.stage(&[], 0).await;
    assert!(quotas(&harness.forecast()).is_empty());
    assert_eq!(harness.provider.calls(), 1);
    harness.shutdown().await;
}

#[compio::test]
async fn a_forecast_reads_the_app_server_cache_without_starting_the_process() {
    let root = std::env::temp_dir().join(format!(
        "ycoding-quota-forecast-loading-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let marker = root.join("spawns");
    let script = format!(
        r#"require('fs').appendFileSync({},'x');let b='';for await(const c of Bun.stdin.stream()){{b+=new TextDecoder().decode(c);while(b.includes('\n')){{let n=b.indexOf('\n');let q=JSON.parse(b.slice(0,n));b=b.slice(n+1);if(q.id!==undefined)console.log(JSON.stringify({{id:q.id,result:q.method==='initialize'?{{}}:{{primary:{{usedPercent:5}}}}}}));}}}}"#,
        serde_json::to_string(marker.to_str().unwrap()).unwrap()
    );
    let mut command = JsonObject::new();
    command.insert("command".into(), "bun".encode());
    command.insert(
        "args".into(),
        JsonValue::Array(vec!["-e".encode(), script.encode()]),
    );
    let mut usage = JsonObject::new();
    usage.insert("codex_app_server".into(), command.encode());
    let mut document = JsonObject::new();
    document.insert("provider_usage".into(), usage.encode());
    let config = Configuration::load(LoadOptions {
        directory: root.clone(),
        roots: Roots::development(&root).unwrap(),
        project: false,
        file: None,
        content: Some(ycoding_schema::stringify_json(&document.encode())),
        env: BTreeMap::new(),
    })
    .unwrap();
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([33; 16], 1),
    )
    .unwrap();
    let service = Service::new(
        credential::Service::new(store.client()),
        Endpoints::default(),
    )
    .unwrap()
    .with_configuration(&config)
    .unwrap()
    .with_store(store.client());
    let _reports = report_support::start(store.client());
    let views = ycoding_core::usage_view::Service::new(
        ycoding_core::session::store::Service::new(store.client()),
        None,
    );
    prepared_support::publish(&store.client(), &views);
    let openai = [provider::Id("openai".into())];
    assert!(service.prepared(&location(), 0).unwrap().is_none());
    assert!(!marker.exists());
    service.list(&openai, false, ORIGIN).await;
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "x");
    assert!(
        service
            .publish(
                &views,
                &location(),
                0,
                &openai,
                NonNegativeInt::new(ORIGIN).unwrap()
            )
            .await
            .unwrap()
    );
    let publication = service.prepared(&location(), 0).unwrap().unwrap();
    let later = publication.backend.quotas.as_ref().unwrap();
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].reason, Some("Quota account is unbound".into()));
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "x");
    service.shutdown().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn published_quotas_stage_into_duckdb_and_hydrate_forecast_history_across_restart() {
    use ycoding_store::{analytics, resources as store_resources};

    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([34; 16], 1),
    )
    .unwrap();
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "codex-restart".into(),
            "openai".into(),
            Some("Work".into()),
            resources::Secret::new(
                ycoding_schema::credential::Value::OAuth(ycoding_schema::credential::OAuth {
                    method_id: ycoding_schema::integration_id::IntegrationMethodId::new(
                        "chatgpt-browser",
                    )
                    .unwrap(),
                    refresh: "refresh-codex".into(),
                    access: "access-codex".into(),
                    expires: NonNegativeInt::new(9_007_199_254_740_991).unwrap(),
                    metadata: None,
                })
                .encode(),
            )
            .unwrap(),
            0,
        )
        .await
        .unwrap();
    let used = Arc::new(AtomicUsize::new(10));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let mut server = {
        let used = used.clone();
        ycoding_core::exec::spawn_local(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (size, bytes) = socket.read(Vec::with_capacity(4096)).await.unwrap();
                let request = String::from_utf8_lossy(&bytes[..size]).to_ascii_lowercase();
                let body = if request.starts_with("get /wham/usage ") {
                    format!(
                        r#"{{"rate_limits":{{"primary_window":{{"used_percent":{},"limit_window_seconds":18000,"reset_at":{}}}}}}}"#,
                        used.load(Ordering::SeqCst),
                        (ORIGIN + 5 * 3_600_000) / 1000
                    )
                } else {
                    "{}".into()
                };
                let _ = socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .into_bytes(),
                    )
                    .await;
            }
        })
    };
    let endpoints = Endpoints(BTreeMap::from([
        ("openai".into(), endpoint.clone()),
        ("codex".into(), endpoint),
    ]));
    let reports = report_support::start(store.client());
    let views = ycoding_core::usage_view::Service::new(
        ycoding_core::session::store::Service::new(store.client()),
        None,
    );
    prepared_support::publish(&store.client(), &views);
    let openai = [provider::Id("openai".into())];

    let first = Service::new(credentials.clone(), endpoints.clone())
        .unwrap()
        .with_store(store.client());
    for (step, pct) in [(10_i64, 10_usize), (20, 20)] {
        used.store(pct, Ordering::SeqCst);
        let at = ORIGIN + step * MINUTE;
        first.get(openai[0].clone(), None, true, at).await;
        assert!(
            first
                .publish(
                    &views,
                    &location(),
                    0,
                    &openai,
                    NonNegativeInt::new(at).unwrap()
                )
                .await
                .unwrap()
        );
    }
    first.shutdown().await.unwrap();

    let snapshot = store.snapshot().unwrap();
    assert_eq!(
        snapshot
            .scan::<store_resources::ProviderQuotaSnapshotTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                10
            )
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        snapshot
            .scan::<store_resources::ProviderQuotaSampleTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                10
            )
            .unwrap()
            .len(),
        2
    );
    drop(snapshot);

    let staged = store
        .analytics()
        .unwrap()
        .report(vec![
            analytics::Query {
                sql: "SELECT provider_id, status FROM provider_quota_snapshot",
                parameters: Vec::new(),
                max_rows: 10,
            },
            analytics::Query {
                sql: "SELECT observed_at, used FROM provider_quota_sample ORDER BY observed_at ASC",
                parameters: Vec::new(),
                max_rows: 10,
            },
        ])
        .unwrap();
    assert_eq!(staged[0].len(), 1);
    assert_eq!(staged[1].len(), 2);

    let restarted = Service::new(credentials, endpoints)
        .unwrap()
        .with_store(store.client());
    used.store(30, Ordering::SeqCst);
    let at = ORIGIN + 30 * MINUTE;
    restarted.get(openai[0].clone(), None, true, at).await;
    assert!(
        restarted
            .publish(
                &views,
                &location(),
                0,
                &openai,
                NonNegativeInt::new(at).unwrap()
            )
            .await
            .unwrap()
    );
    let publication = restarted.prepared(&location(), 0).unwrap().unwrap();
    let quotas = publication.backend.quotas.as_ref().unwrap();
    assert_eq!(quotas.len(), 1);
    assert_eq!(
        quotas[0].state,
        usage_forecast::QuotaState("estimated".into())
    );
    assert!(quotas[0].rate_per_hour.is_some());

    restarted.shutdown().await.unwrap();
    server.abort();
    drop(reports);
}
