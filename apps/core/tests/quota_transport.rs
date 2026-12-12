use compio::{
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use futures_channel::oneshot;
use std::collections::BTreeMap;
use ycoding_core::resources::{
    catalog::{Catalog, models_dev},
    credential,
    model::{
        Resolver,
        quota::{Endpoints, Service},
    },
};
use ycoding_schema::{DomainDecode, DomainEncode, parse_json, provider};
use ycoding_store::{Metadata, Options, Store, native, resources};

#[path = "report_support/prepared.rs"]
mod prepared_support;
#[path = "report_support/quota.rs"]
mod quota_support;
mod report_support;

#[compio::test]
async fn quota_refresh_is_read_only_does_not_block_resolution_and_fences_replaced_account() {
    let store = Store::disposable(
        Options::core(),
        ycoding_store::Catalog::new(1, resources::TABLES),
        Metadata::new([10; 16], 1),
    )
    .unwrap();
    let credentials = credential::Service::new(store.client());
    let secret = resources::Secret::new(
        ycoding_schema::credential::Value::Key(ycoding_schema::credential::Key {
            key: "fixture-key".into(),
            metadata: None,
        })
        .encode(),
    )
    .unwrap();
    let saved = credentials
        .create(
            "fixture-id".into(),
            "openrouter".into(),
            Some("Work".into()),
            secret.clone(),
            0,
        )
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let worker = ycoding_core::exec::spawn_local(async move {
        let mut entered = Some(entered_tx);
        let mut release = Some(release_rx);
        for (path, status, body) in [
            ("/key", 200, r#"{"data":{"usage_daily":0}}"#),
            ("/credits", 403, r#"{}"#),
        ] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (size, bytes) = socket.read(Vec::with_capacity(4096)).await.unwrap();
            let request = String::from_utf8(bytes[..size].to_vec()).unwrap();
            assert!(request.starts_with(&format!("GET {path} HTTP/1.1")));
            assert!(
                request
                    .to_lowercase()
                    .contains("authorization: bearer fixture-key")
            );
            if let Some(entered) = entered.take() {
                entered.send(()).unwrap();
                release.take().unwrap().await.unwrap();
            }
            socket.write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).into_bytes()).await.0.unwrap();
        }
    });
    let usage = Service::new(
        credentials.clone(),
        Endpoints(BTreeMap::from([("openrouter".into(), endpoint)])),
    )
    .unwrap();
    let pending = {
        let usage = usage.clone();
        ycoding_core::exec::spawn(async move {
            usage
                .get(provider::Id("openrouter".into()), None, false, 100)
                .await
        })
    };
    entered_rx.await.unwrap();
    assert_eq!(credentials.get(saved.id()).unwrap().unwrap(), saved);
    let mut catalog = Catalog::new(
        models_dev::normalize(
            &parse_json(include_str!(
                "fixtures/model-catalog/models-dev-reasoning.json"
            ))
            .unwrap(),
        )
        .unwrap(),
    );
    catalog
        .configure(&[
            parse_json(r#"{"providers":{"openai":{"settings":{"apiKey":"fixture"}}}}"#).unwrap(),
        ])
        .unwrap();
    let selection = ycoding_schema::model::Ref {
        id: "gpt-reasoning".into(),
        provider_id: provider::Id("openai".into()),
        variant: None,
        profile: None,
    };
    assert!(
        Resolver::new(catalog)
            .resolve(&selection, &[], None)
            .is_ok()
    );
    credentials
        .create(
            "ignored".into(),
            "openrouter".into(),
            Some("Work".into()),
            secret,
            1,
        )
        .await
        .unwrap();
    release_tx.send(()).unwrap();
    let result = pending.await.unwrap();
    assert_eq!(result.status, "unsupported".into());
    assert_eq!(
        result.message,
        Some("Provider usage account changed during refresh".into())
    );
    assert!(result.windows.is_empty());
    assert!(!format!("{result:?}").contains("fixture-key"));
    assert!(!format!("{result:?}").contains("fixture-id"));
    worker.await.unwrap();
    usage.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
}

#[compio::test]
async fn rotated_credential_generation_keeps_stale_windows_and_never_serves_unloaded_generation() {
    let (store, credentials, saved) = codex_account([15; 16]).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let worker = ycoding_core::exec::spawn_local(async move {
        for (token, status, body) in [
            ("fixture-access-0", 200, codex(25)),
            ("fixture-access-1", 503, "{}".into()),
        ] {
            let (mut socket, received) = accept_usage(&listener).await;
            assert_eq!(received, token);
            respond(&mut socket, status, &body).await;
        }
    });
    let usage = Service::new(
        credentials.clone(),
        Endpoints(BTreeMap::from([
            ("openai".into(), endpoint.clone()),
            ("codex".into(), endpoint),
        ])),
    )
    .unwrap();
    let usage = usage.with_store(store.client());
    let openai = provider::Id("openai".into());
    let first = usage.get(openai.clone(), None, false, 100).await;
    assert_eq!(first.status, "available".into());
    assert_eq!(first.windows[0].used, Some(25.0));
    let _reports = report_support::start(store.client());
    let views = ycoding_core::usage_view::Service::new(
        ycoding_core::session::store::Service::new(store.client()),
        None,
    );
    prepared_support::publish(&store.client(), &views);
    publish_openai(&usage, &views, 150).await;
    assert!(openai_quotas(&usage) > 0);

    let rotated = rotate(&credentials, &saved, 1, 200).await;
    assert_eq!(rotated.generation(), saved.generation() + 1);
    assert_eq!(rotated.account_generation(), saved.account_generation());
    assert_eq!(openai_quotas(&usage), 0);

    let second = usage.get(openai, None, false, 1_000).await;
    worker.await.unwrap();
    assert_eq!(second.status, "stale".into());
    assert_eq!(second.message, Some("Provider usage refresh failed".into()));
    assert_eq!(second.windows, first.windows);
    assert_eq!(second.updated_at, first.updated_at);
    assert_eq!(second.source, first.source);
    assert_eq!(second.stability, first.stability);
    for snapshot in [&first, &second] {
        let debug = format!("{snapshot:?}");
        assert!(!debug.contains("fixture-access"));
        assert!(!debug.contains("fixture-codex"));
    }
    usage.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    drop(store);
}

#[compio::test]
async fn older_generation_refresh_completing_late_neither_joins_nor_replaces_rotated_quota() {
    let (store, credentials, saved) = codex_account([16; 16]).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let worker = ycoding_core::exec::spawn_local(async move {
        let (mut older, token) = accept_usage(&listener).await;
        assert_eq!(token, "fixture-access-0");
        entered_tx.send(()).unwrap();
        let (mut rotated, token) = accept_usage(&listener).await;
        assert_eq!(token, "fixture-access-1");
        respond(&mut rotated, 200, &codex(50)).await;
        release_rx.await.unwrap();
        respond(&mut older, 200, &codex(10)).await;
    });
    let usage = Service::new(
        credentials.clone(),
        Endpoints(BTreeMap::from([
            ("openai".into(), endpoint.clone()),
            ("codex".into(), endpoint),
        ])),
    )
    .unwrap();
    let usage = usage.with_store(store.client());
    let openai = provider::Id("openai".into());
    let pending = {
        let usage = usage.clone();
        let openai = openai.clone();
        ycoding_core::exec::spawn(async move { usage.get(openai, None, false, 100).await })
    };
    entered_rx.await.unwrap();
    rotate(&credentials, &saved, 1, 150).await;
    let rotated = ycoding_core::exec::timeout(
        std::time::Duration::from_secs(10),
        usage.get(openai.clone(), None, false, 200),
    )
    .await
    .expect("a rotated generation must not join the older pending refresh");
    assert_eq!(rotated.status, "available".into());
    assert_eq!(rotated.windows[0].used, Some(50.0));
    release_tx.send(()).unwrap();
    pending.await.unwrap();
    worker.await.unwrap();

    let cached = usage.get(openai, None, false, 300).await;
    assert_eq!(cached.status, "available".into());
    assert_eq!(cached.windows[0].used, Some(50.0));
    assert_eq!(cached.windows.len(), 2);
    let publication = quota_support::publish(
        &store.client(),
        &usage,
        &[provider::Id("openai".into())],
        &quota_location(),
        350,
    )
    .await;
    assert_eq!(publication.backend.quotas.as_ref().unwrap().len(), 2);
    usage.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    drop(store);
}

fn codex_secret(access: &str) -> resources::Secret {
    resources::Secret::new(
        ycoding_schema::credential::Value::OAuth(ycoding_schema::credential::OAuth {
            method_id: ycoding_schema::integration_id::IntegrationMethodId::new("chatgpt-browser")
                .unwrap(),
            refresh: "fixture-codex-refresh".into(),
            access: access.into(),
            expires: ycoding_schema::schema::NonNegativeInt::new(9_007_199_254_740_991).unwrap(),
            metadata: None,
        })
        .encode(),
    )
    .unwrap()
}

async fn codex_account(seed: [u8; 16]) -> (Store, credential::Service, credential::Info) {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new(seed, 1),
    )
    .unwrap();
    let credentials = credential::Service::new(store.client());
    let saved = credentials
        .create(
            "fixture-codex".into(),
            "openai".into(),
            Some("Work".into()),
            codex_secret("fixture-access-0"),
            0,
        )
        .await
        .unwrap();
    (store, credentials, saved)
}

async fn rotate(
    credentials: &credential::Service,
    expected: &credential::Info,
    index: usize,
    now: i64,
) -> credential::Info {
    let secret = codex_secret(&format!("fixture-access-{index}"));
    credentials
        .refresh(expected.clone(), now, async move { Ok(secret) })
        .await
        .unwrap()
        .unwrap()
}

fn quota_location() -> ycoding_schema::location::Ref {
    ycoding_schema::location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap())
        .unwrap()
}

async fn publish_openai(usage: &Service, views: &ycoding_core::usage_view::Service, now: i64) {
    assert!(
        usage
            .publish(
                views,
                &quota_location(),
                0,
                &[provider::Id("openai".into())],
                ycoding_schema::schema::NonNegativeInt::new(now).unwrap()
            )
            .await
            .unwrap()
    );
}

fn openai_quotas(usage: &Service) -> usize {
    usage
        .prepared(&quota_location(), 0)
        .unwrap()
        .map_or(0, |value| {
            value
                .backend
                .quotas
                .as_ref()
                .unwrap()
                .iter()
                .filter(|quota| quota.provider_id == provider::Id("openai".into()))
                .count()
        })
}

fn codex(percent: u32) -> String {
    format!(
        r#"{{"rate_limits":{{"primary_window":{{"used_percent":{percent},"limit_window_seconds":18000,"reset_at":1800009000}},"secondary_window":{{"used_percent":10,"limit_window_seconds":604800,"reset_at":1800604800}}}}}}"#
    )
}

async fn accept_usage(listener: &TcpListener) -> (TcpStream, String) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let (size, bytes) = socket.read(Vec::with_capacity(4096)).await.unwrap();
    let request = String::from_utf8(bytes[..size].to_vec()).unwrap();
    assert!(request.starts_with("GET /wham/usage HTTP/1.1"), "{request}");
    let token = request
        .lines()
        .find_map(|line| {
            line.to_lowercase()
                .strip_prefix("authorization: bearer ")
                .map(str::to_owned)
        })
        .unwrap();
    (socket, token)
}

async fn respond(socket: &mut TcpStream, status: u16, body: &str) {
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
