use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::TcpListener,
};
use futures_channel::oneshot;
use futures_util::FutureExt;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    generation_activity,
    resources::{credential, model::quota},
    session::store,
    usage_dashboard, usage_view,
};
use ycoding_schema::{
    DomainDecode, DomainEncode, location, parse_json, provider, provider_usage,
    schema::NonNegativeInt, usage_dashboard as domain,
};
use ycoding_store::{Metadata, Options, Store, native, resources::Secret};

#[path = "report_support/prepared.rs"]
mod prepared_support;
#[path = "report_support/mod.rs"]
mod report_support;

struct Request {
    respond: oneshot::Sender<(u16, String)>,
    closed: oneshot::Receiver<()>,
}

struct Endpoint {
    url: String,
    calls: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
    requests: async_channel::Receiver<Request>,
    stop: oneshot::Sender<()>,
    task: ycoding_core::exec::TaskHandle<()>,
}

impl Endpoint {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let (send, requests) = async_channel::unbounded();
        let (stop, mut stopped) = oneshot::channel();
        let observed = calls.clone();
        let connections = active.clone();
        let task = ycoding_core::exec::spawn_local(async move {
            let mut tasks = ycoding_core::exec::JoinSet::new();
            loop {
                let (mut socket, _) = futures_util::select! {
                    _ = (&mut stopped).fuse() => break,
                    accepted = listener.accept().fuse() => accepted.unwrap(),
                };
                let send = send.clone();
                let observed = observed.clone();
                let connections = connections.clone();
                tasks.spawn_local(async move {
                    let mut bytes = Vec::new();
                    while !bytes.ends_with(b"\r\n\r\n") {
                        let (count, byte) = socket.read(Vec::with_capacity(1)).await.unwrap();
                        assert_eq!(count, 1);
                        bytes.push(byte[0]);
                        assert!(bytes.len() <= 8192);
                    }
                    assert!(bytes.starts_with(b"GET /wham/usage HTTP/1.1\r\n"));
                    let headers = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
                    assert!(headers.contains("oai-product-sku: codex\r\n"), "{headers}");
                    assert!(headers.contains("originator: codex desktop\r\n"), "{headers}");
                    observed.fetch_add(1, Ordering::SeqCst);
                    connections.fetch_add(1, Ordering::SeqCst);
                    let (respond, response) = oneshot::channel();
                    let (closed, receiver) = oneshot::channel();
                    send.try_send(Request { respond, closed: receiver }).unwrap();
                    let reply = {
                        let mut read_fut =
                            std::pin::pin!(socket.read(Vec::with_capacity(1)).fuse());
                        let mut resp_fut = std::pin::pin!(response.fuse());
                        futures_util::select! {
                            response = resp_fut => Some(response.unwrap()),
                            BufResult(read, _) = read_fut => {
                                assert_eq!(read.unwrap(), 0);
                                None
                            }
                        }
                    };
                    if let Some((status, body)) = reply {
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
                    connections.fetch_sub(1, Ordering::SeqCst);
                    let _ = closed.send(());
                });
            }
            while let Some(result) = tasks.join_next().await {
                result.unwrap();
            }
        });
        Self {
            url,
            calls,
            active,
            requests,
            stop,
            task,
        }
    }

    async fn next(&mut self) -> Request {
        ycoding_core::exec::timeout(Duration::from_secs(5), self.requests.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn close(self) {
        self.stop.send(()).unwrap();
        self.task.await.unwrap();
    }
}

struct Fixture {
    _reports: report_support::Reports,
    store: Store,
    credentials: credential::Service,
    quota: quota::Service,
    views: usage_view::Service,
    dashboard: usage_dashboard::Service,
    endpoint: Endpoint,
    clock: Arc<AtomicU64>,
}

fn location() -> location::Ref {
    location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap()
}

fn secret(value: &str) -> Secret {
    Secret::new(
        parse_json(&format!(
            r#"{{"type":"oauth","methodID":"chatgpt-browser","refresh":"refresh-{value}","access":"{value}","expires":9007199254740991}}"#
        ))
        .unwrap(),
    )
    .unwrap()
}

fn response(used: u32) -> String {
    format!(
        r#"{{"rate_limits":{{"primary_window":{{"used_percent":{used},"limit_window_seconds":18000}}}}}}"#
    )
}

impl Fixture {
    async fn new() -> Self {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([12; 16], 1),
        )
        .unwrap();
        let credentials = credential::Service::new(store.client());
        credentials
            .create(
                "cred_one".into(),
                "openai".into(),
                Some("First".into()),
                secret("synthetic-one"),
                0,
            )
            .await
            .unwrap();
        let endpoint = Endpoint::new().await;
        let quota = quota::Service::new(
            credentials.clone(),
            quota::Endpoints(BTreeMap::from([
                ("openai".into(), endpoint.url.clone()),
                ("codex".into(), endpoint.url.clone()),
            ])),
        )
        .unwrap()
        .with_store(store.client());
        let clock = Arc::new(AtomicU64::new(0));
        let started = std::time::Instant::now();
        let elapsed = clock.clone();
        let quota = quota.with_clock(Arc::new(move || {
            started + Duration::from_millis(elapsed.load(Ordering::SeqCst))
        }));
        let reports = report_support::start(store.client());
        let views = usage_view::Service::new(store::Service::new(store.client()), None);
        prepared_support::publish(&store.client(), &views);
        let dashboard = usage_dashboard::Service::new(
            views.clone(),
            generation_activity::Service::new(0, 0),
            Arc::new(|| (0, 0)),
        );
        Self {
            _reports: reports,
            store,
            credentials,
            quota,
            views,
            dashboard,
            endpoint,
            clock,
        }
    }

    fn load(
        &self,
        id: &str,
        refresh: bool,
        now: i64,
    ) -> ycoding_core::exec::TaskHandle<provider_usage::Snapshot> {
        let quota = self.quota.clone();
        let id = id.into();
        ycoding_core::exec::spawn(async move {
            quota
                .get(provider::Id("openai".into()), Some(&id), refresh, now)
                .await
        })
    }

    async fn publish(&self, generation: u64, now: i64) {
        self.clock.store(now as u64, Ordering::SeqCst);
        prepared_support::publish(&self.store.client(), &self.views);
        assert!(
            self.quota
                .publish(
                    &self.views,
                    &location(),
                    generation,
                    &[provider::Id("openai".into())],
                    NonNegativeInt::new(now).unwrap()
                )
                .await
                .unwrap()
        );
    }

    async fn close(self) {
        self.dashboard.shutdown().await.unwrap();
        self.quota.shutdown().await.unwrap();
        self.endpoint.close().await;
    }
}

#[compio::test]
async fn dashboard_read_does_not_retain_a_provider_execution_capability() {
    let fixture = Fixture::new().await;
    let cached = domain::Input::decode(&parse_json("{}").unwrap()).unwrap();
    assert!(matches!(
        fixture.dashboard.read(domain::Quota::Preparing, &cached),
        domain::Info::Ready(_)
    ));
    let input = domain::Input::decode(&parse_json(r#"{"refresh":true}"#).unwrap()).unwrap();
    assert!(matches!(
        fixture.dashboard.read(domain::Quota::Preparing, &input),
        domain::Info::Ready(ready) if matches!(ready.quota, domain::Quota::Preparing)
    ));
    assert!(fixture.quota.prepared(&location(), 7).unwrap().is_none());
    assert_eq!(fixture.endpoint.calls.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.endpoint.active.load(Ordering::SeqCst), 0);
    fixture.close().await;
}

#[compio::test]
async fn identity_and_configuration_changes_do_not_alias_publications_or_late_completions() {
    let mut fixture = Fixture::new().await;
    fixture
        .credentials
        .create(
            "cred_two".into(),
            "openai".into(),
            Some("Second".into()),
            secret("synthetic-two"),
            0,
        )
        .await
        .unwrap();
    let old = fixture.load("cred_one", false, 0);
    let first = fixture.endpoint.next().await;
    fixture
        .credentials
        .update(
            "cred_one".into(),
            None,
            Some(secret("synthetic-replaced")),
            1,
        )
        .await
        .unwrap();
    let current = fixture.load("cred_one", false, 1);
    let second = fixture.endpoint.next().await;
    let other = fixture.load("cred_two", false, 1);
    let third = fixture.endpoint.next().await;
    second.respond.send((200, response(20))).unwrap();
    third.respond.send((200, response(30))).unwrap();
    assert_eq!(current.await.unwrap().windows[0].used, Some(20.0));
    assert_eq!(other.await.unwrap().windows[0].used, Some(30.0));
    first.respond.send((200, response(10))).unwrap();
    let stale = old.await.unwrap();
    assert_eq!(stale.status, "unsupported".into());
    assert_eq!(
        stale.message,
        Some("Provider usage account changed during refresh".into())
    );
    assert!(stale.windows.is_empty());
    fixture.publish(7, 2).await;
    let published = fixture.quota.prepared(&location(), 7).unwrap().unwrap();
    assert_eq!(
        published
            .providers
            .iter()
            .map(|value| (
                value.profile.as_ref().unwrap().to_utf8().unwrap(),
                value.windows[0].used
            ))
            .collect::<Vec<_>>(),
        vec![
            ("First".to_owned(), Some(20.0)),
            ("Second".to_owned(), Some(30.0))
        ]
    );
    assert!(fixture.quota.prepared(&location(), 8).unwrap().is_none());
    fixture.views.invalidate();
    assert!(fixture.quota.prepared(&location(), 7).unwrap().is_none());
    fixture.publish(8, 3).await;
    assert!(fixture.quota.prepared(&location(), 7).unwrap().is_none());
    assert!(fixture.quota.prepared(&location(), 8).unwrap().is_some());
    fixture
        .credentials
        .update("cred_one".into(), Some("Renamed".into()), None, 4)
        .await
        .unwrap();
    assert!(fixture.quota.prepared(&location(), 8).unwrap().is_none());
    assert_eq!(fixture.endpoint.calls.load(Ordering::SeqCst), 3);
    fixture.close().await;
}

#[compio::test]
async fn quota_ttl_refresh_and_pending_dedup_preserve_reported_zero_false_and_absence() {
    let mut fixture = Fixture::new().await;
    let first = fixture.load("cred_one", false, 0);
    let request = fixture.endpoint.next().await;
    let id = "cred_one".into();
    let mut joined = Box::pin(
        fixture
            .quota
            .get(provider::Id("openai".into()), Some(&id), true, 0),
    );
    futures_util::select_biased! { _ = (&mut joined).fuse() => panic!("refresh must join the pending load"), _ = std::future::ready(()).fuse() => {} }
    request.respond.send((200, response(0))).unwrap();
    let initial = first.await.unwrap();
    assert_eq!(joined.await, initial);
    assert_eq!(initial.windows[0].used, Some(0.0));
    assert_eq!(initial.windows[0].remaining, None);
    assert_eq!(initial.windows[0].limit, None);
    assert_eq!(
        fixture.load("cred_one", false, 299_999).await.unwrap(),
        initial
    );
    assert_eq!(fixture.endpoint.calls.load(Ordering::SeqCst), 1);
    let expired = 300_000;
    let next = fixture.load("cred_one", false, expired);
    fixture
        .endpoint
        .next()
        .await
        .respond
        .send((200, response(0)))
        .unwrap();
    assert_eq!(next.await.unwrap().windows[0].used, Some(0.0));
    assert_eq!(fixture.endpoint.calls.load(Ordering::SeqCst), 2);
    let refresh = fixture.load("cred_one", true, expired);
    let request = fixture.endpoint.next().await;
    let id = "cred_one".into();
    let mut joined = Box::pin(fixture.quota.get(
        provider::Id("openai".into()),
        Some(&id),
        true,
        expired,
    ));
    futures_util::select_biased! { _ = (&mut joined).fuse() => panic!("refresh must join the pending load"), _ = std::future::ready(()).fuse() => {} }
    request.respond.send((200, response(0))).unwrap();
    assert_eq!(refresh.await.unwrap(), joined.await);
    assert_eq!(fixture.endpoint.calls.load(Ordering::SeqCst), 3);
    let account = ycoding_core::resources::model::account_identity(
        &fixture
            .credentials
            .get(&"cred_one".into())
            .unwrap()
            .unwrap(),
    );
    fixture.quota.observe(provider_usage::Observation::decode(&parse_json(&format!(r#"{{"providerID":"openai","label":"Synthetic","source":"response_stream","stability":"observed","observedAt":{},"windows":[{{"id":"tokens","label":"Tokens","unit":"tokens","used":0,"remaining":0,"unlimited":false,"resetAt":0}}]}}"#, expired + 1)).unwrap()).unwrap(), Some(account)).unwrap();
    fixture.publish(7, expired + 1).await;
    let published = fixture.quota.prepared(&location(), 7).unwrap().unwrap();
    let window = &published.providers[0].windows[0];
    assert_eq!(
        (window.used, window.remaining, window.unlimited),
        (Some(0.0), Some(0.0), Some(false))
    );
    assert_eq!(window.limit, None);
    assert_eq!(window.reset_at.unwrap().get(), 0);
    fixture.close().await;
}

#[compio::test]
async fn malformed_or_failed_quota_producers_return_only_the_generic_failure() {
    let mut fixture = Fixture::new().await;
    for (now, status, body) in [
        (0, 200, "[]"),
        (300_000, 503, r#"{"token":"synthetic-internal-diagnostic"}"#),
    ] {
        fixture.quota.request_refresh(&location(), 7).unwrap();
        fixture.clock.store(now as u64, Ordering::SeqCst);
        let quota = fixture.quota.clone();
        let views = fixture.views.clone();
        let pending = ycoding_core::exec::spawn(async move {
            quota
                .publish(
                    &views,
                    &location(),
                    7,
                    &[provider::Id("openai".into())],
                    NonNegativeInt::new(now).unwrap(),
                )
                .await
        });
        let request = fixture.endpoint.next().await;
        request.respond.send((status, body.to_owned())).unwrap();
        assert!(pending.await.unwrap().unwrap());
        let prepared = fixture.quota.prepared(&location(), 7).unwrap().unwrap();
        let snapshot = &prepared.providers[0];
        assert_eq!(snapshot.status, "error".into());
        assert_eq!(
            snapshot.message,
            Some("Provider usage refresh failed".into())
        );
        assert!(snapshot.windows.is_empty());
        assert!(!format!("{:?}", snapshot.encode()).contains("synthetic-internal-diagnostic"));
        assert_eq!(fixture.endpoint.active.load(Ordering::SeqCst), 0);
        fixture.quota.request_refresh(&location(), 7).unwrap();
        let requests = fixture.endpoint.requests.clone();
        let republish = fixture.publish(7, now + 1).fuse();
        futures_util::pin_mut!(republish);
        futures_util::select! {
            _ = republish => {},
            _ = requests.recv().fuse() => panic!("client refresh polled the provider early"),
        }
        let current = fixture
            .quota
            .read_prepared(&location(), 7)
            .unwrap()
            .unwrap();
        assert_eq!(&current.providers[0], snapshot);
    }
    fixture.close().await;
}

#[compio::test]
async fn shutdown_cancels_and_joins_active_work_and_releases_all_connections() {
    let mut fixture = Fixture::new().await;
    fixture
        .credentials
        .create(
            "cred_two".into(),
            "openai".into(),
            Some("Second".into()),
            secret("synthetic-two"),
            0,
        )
        .await
        .unwrap();
    let first = fixture.load("cred_one", false, 0);
    let first_connection = fixture.endpoint.next().await;
    let second = fixture.load("cred_two", false, 0);
    let second_connection = fixture.endpoint.next().await;
    assert_eq!(fixture.endpoint.active.load(Ordering::SeqCst), 2);
    fixture.quota.shutdown().await.unwrap();
    let Request {
        respond: _first_response,
        closed: first_closed,
    } = first_connection;
    let Request {
        respond: _second_response,
        closed: second_closed,
    } = second_connection;
    ycoding_core::exec::timeout(Duration::from_secs(5), first_closed)
        .await
        .unwrap()
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), second_closed)
        .await
        .unwrap()
        .unwrap();
    for pending in [first, second] {
        let snapshot = pending.await.unwrap();
        assert_eq!(snapshot.status, "error".into());
        assert_eq!(
            snapshot.message,
            Some("Provider usage publication failed".into())
        );
        assert!(snapshot.windows.is_empty());
    }
    assert_eq!(fixture.endpoint.active.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.endpoint.calls.load(Ordering::SeqCst), 2);
    assert!(fixture.quota.prepared(&location(), 7).is_err());
    fixture.dashboard.shutdown().await.unwrap();
    assert!(matches!(
        fixture.dashboard.read(
            domain::Quota::Preparing,
            &domain::Input::decode(&parse_json("{}").unwrap()).unwrap()
        ),
        domain::Info::Error { .. }
    ));
    fixture.endpoint.close().await;
}

#[compio::test]
async fn scheduled_provider_fetches_follow_the_configured_clock_not_view_demand() {
    use ycoding_core::resources::config::{Configuration, LoadOptions, Roots};
    for seconds in [300, 120] {
        let mut fixture = Fixture::new().await;
        if seconds != 300 {
            let root = std::env::temp_dir().join(format!("usage-interval-{}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            let file = root.join("ycoding.jsonc");
            std::fs::write(
                &file,
                r#"{"provider_usage":{"refresh_interval_seconds":120}}"#,
            )
            .unwrap();
            let configuration = Configuration::load(LoadOptions {
                roots: Roots::development(&root).unwrap(),
                directory: root.clone(),
                project: false,
                file: Some(file),
                content: None,
                env: BTreeMap::new(),
            })
            .unwrap();
            assert!(configuration.diagnostics.is_empty());
            fixture.quota = fixture.quota.with_configuration(&configuration).unwrap();
            std::fs::remove_dir_all(root).unwrap();
        }
        let interval = seconds * 1_000;
        let publications = Arc::new(AtomicUsize::new(0));
        let observed = publications.clone();
        let _observation = fixture
            .quota
            .observe_publications(move |place, generation| {
                assert_eq!(place, &location());
                assert_eq!(generation, 7);
                observed.fetch_add(1, Ordering::SeqCst);
            });
        let mut calls = 0;
        for (now, expected, status) in [
            (100, 1, 200),
            (100 + interval - 1, 1, 200),
            (100 + interval, 2, 200),
            (101 + interval, 2, 200),
            (100 + 2 * interval, 3, 503),
            (101 + 2 * interval, 3, 503),
            (100 + 3 * interval, 4, 200),
        ] {
            fixture.clock.store(now as u64, Ordering::SeqCst);
            fixture.quota.ensure_loaded_demand(&location(), 7).unwrap();
            let due = fixture.quota.needs_publish(&location(), 7).unwrap();
            assert_eq!(
                due,
                calls < expected,
                "scheduler at {now}, {seconds}s interval"
            );
            if due {
                let requests = fixture.endpoint.requests.clone();
                let result = fixture.publish(7, now).fuse();
                futures_util::pin_mut!(result);
                loop {
                    futures_util::select! {
                        _ = result => break,
                        request = requests.recv().fuse() => {
                            calls += 1;
                            request.unwrap().respond.send((status, response(calls * 10))).unwrap();
                        }
                    }
                }
            }
            assert_eq!(calls, expected, "fetch at {now} with {seconds}s interval");
            assert_eq!(publications.load(Ordering::SeqCst), expected as usize);
            if expected < 2 {
                continue;
            }
            let published = fixture
                .quota
                .read_prepared(&location(), 7)
                .unwrap()
                .unwrap();
            let snapshot = &published.providers[0];
            assert_eq!(
                snapshot.windows[0].used,
                Some(if expected == 4 { 40.0 } else { 20.0 })
            );
            assert_eq!(
                snapshot.status.as_str(),
                Some(if expected == 3 { "stale" } else { "available" })
            );
            assert_eq!(
                snapshot.updated_at.get(),
                if expected == 4 { now } else { 100 + interval }
            );
            for payload in [
                r#"{"refresh":true}"#,
                r#"{"refresh":true,"breakdown":{"group":"model","limit":25}}"#,
            ] {
                let input = domain::Input::decode(&parse_json(payload).unwrap()).unwrap();
                let quota = domain::Quota::Ready {
                    providers: published.providers.clone(),
                    forecast: published.backend.clone(),
                };
                let domain::Info::Ready(info) = fixture.dashboard.read(quota, &input) else {
                    panic!("prepared dashboard expected")
                };
                let domain::Quota::Ready { providers, .. } = &info.quota else {
                    panic!("missing quota")
                };
                assert_eq!(&providers[0], snapshot);
            }
            assert_eq!(
                fixture.endpoint.calls.load(Ordering::SeqCst),
                expected as usize
            );
        }
        fixture.close().await;
    }
}
#[compio::test]
async fn failed_first_fetch_after_restart_keeps_only_the_same_account_snapshot() {
    let mut fixture = Fixture::new().await;
    let first = fixture.load("cred_one", false, 100);
    fixture
        .endpoint
        .next()
        .await
        .respond
        .send((200, response(41)))
        .unwrap();
    assert_eq!(first.await.unwrap().windows[0].used, Some(41.0));
    fixture.publish(7, 100).await;
    fixture.quota.shutdown().await.unwrap();
    fixture.quota = quota::Service::new(
        fixture.credentials.clone(),
        quota::Endpoints(BTreeMap::from([
            ("openai".into(), fixture.endpoint.url.clone()),
            ("codex".into(), fixture.endpoint.url.clone()),
        ])),
    )
    .unwrap()
    .with_store(fixture.store.client());
    fixture
        .credentials
        .create(
            "cred_two".into(),
            "openai".into(),
            Some("Second".into()),
            secret("synthetic-two"),
            101,
        )
        .await
        .unwrap();
    let requests = fixture.endpoint.requests.clone();
    let responses = async {
        for _ in 0..2 {
            requests
                .recv()
                .await
                .unwrap()
                .respond
                .send((503, String::new()))
                .unwrap();
        }
    };
    futures_util::join!(fixture.publish(8, 400_000), responses);
    let publication = fixture
        .quota
        .read_prepared(&location(), 8)
        .unwrap()
        .unwrap();
    let first = &publication.providers[0];
    assert_eq!(first.profile.as_ref().unwrap().as_str(), Some("First"));
    assert_eq!(first.status.as_str(), Some("stale"));
    assert_eq!(first.updated_at.get(), 100);
    assert_eq!(first.windows[0].used, Some(41.0));
    let second = &publication.providers[1];
    assert_eq!(second.profile.as_ref().unwrap().as_str(), Some("Second"));
    assert_eq!(second.status.as_str(), Some("error"));
    assert!(second.windows.is_empty());
    fixture.close().await;
}
