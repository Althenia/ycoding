mod support;

use std::time::Duration;
use support::*;
use ycoding_client::{Client, Endpoint, Error, Scope, from_json};
use ycoding_core::exec::timeout;
use ycoding_core::ycoding_schema::parse_json;
use ycoding_runtime::{LocalAuth, standard};

const CALLS: usize = 100;

#[compio::test]
async fn critical_writes_local_acknowledgement() {
    let server = start(
        services(LocalAuth::with_password("synthetic"), true),
        standard().unwrap(),
    )
    .await;
    let origin = format!("http://{}", server.address());
    let client = Client::connect(Endpoint::explicit(&origin, Some("synthetic".into())).unwrap())
        .await
        .unwrap();
    let mut samples = Vec::new();
    for _ in 0..CALLS {
        let input = from_json(parse_json(r#"{"params":{"sessionID":"ses_get"}}"#).unwrap());
        let scope = Scope::Session("ses_get".into());
        let start = std::time::Instant::now();
        client
            .call("session.interrupt", scope, input)
            .await
            .unwrap();
        samples.push(start.elapsed());
    }
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    samples.sort_unstable();
    let p95 = samples[(95 * CALLS).div_ceil(100) - 1];
    eprintln!("idle interrupt acknowledgement n={CALLS} p95={p95:?}");
    assert!(p95 < Duration::from_millis(100));
}

#[compio::test]
async fn critical_writes_local_acknowledgement_under_read_pressure() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let server = start(
        services(LocalAuth::with_password("synthetic"), true),
        standard().unwrap(),
    )
    .await;
    let origin = format!("http://{}", server.address());
    let client = Client::connect(Endpoint::explicit(&origin, Some("synthetic".into())).unwrap())
        .await
        .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let mut readers = Vec::new();
    for _ in 0..16 {
        let client = client.clone();
        let stop = stop.clone();
        readers.push(compio::runtime::spawn(async move {
            while !stop.load(Ordering::Acquire) {
                let input = from_json(parse_json("{}").unwrap());
                let _ = client.call("server.get", Scope::Machine, input).await;
            }
        }));
    }
    let mut samples = Vec::new();
    for _ in 0..CALLS {
        let input = from_json(parse_json(r#"{"params":{"sessionID":"ses_get"}}"#).unwrap());
        let scope = Scope::Session("ses_get".into());
        let start = std::time::Instant::now();
        client
            .call("session.interrupt", scope, input)
            .await
            .unwrap();
        samples.push(start.elapsed());
    }
    stop.store(true, Ordering::Release);
    for reader in readers {
        let _ = reader.await;
    }
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    samples.sort_unstable();
    let p95 = samples[(95 * CALLS).div_ceil(100) - 1];
    eprintln!("read-pressure interrupt acknowledgement n={CALLS} p95={p95:?}");
    assert!(p95 < Duration::from_millis(100));
}

#[compio::test]
async fn shared_subscription_disconnect_and_reconnect_leave_server_healthy() {
    timeout(Duration::from_secs(30), async {
        let server = start(
            services(LocalAuth::with_password("synthetic"), true),
            standard().unwrap(),
        )
        .await;
        let origin = format!("http://{}", server.address());
        let endpoint = || Endpoint::explicit(&origin, Some("synthetic".into())).unwrap();
        for _ in 0..2 {
            let client = Client::connect(endpoint()).await.unwrap();
            let payload = from_json(parse_json(r#"{"scope":{"global":{}}}"#).unwrap());
            let mut subscription = client
                .subscribe("event.subscribe", Scope::Global, payload)
                .await
                .unwrap();
            assert!(subscription.next().await.unwrap().is_some());
            client.shutdown().await.unwrap();
            assert!(matches!(subscription.next().await, Ok(None) | Err(_)));
        }
        let probe = Client::connect(endpoint()).await.unwrap();
        assert!(matches!(
            probe
                .call(
                    "arbitrary.http",
                    Scope::Global,
                    from_json(parse_json("{}").unwrap())
                )
                .await,
            Err(Error::UnknownOperation(_))
        ));
        probe
            .call(
                "health.get",
                Scope::Machine,
                from_json(parse_json("{}").unwrap()),
            )
            .await
            .unwrap();
        probe.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn connection_ends_record_the_closing_side_and_reason() {
    let log = runtime_log();
    timeout(Duration::from_secs(30), async {
        let server = start(
            services(LocalAuth::with_password("synthetic"), true),
            standard().unwrap(),
        )
        .await;
        let origin = format!("http://{}", server.address());
        let endpoint = || Endpoint::explicit(&origin, Some("synthetic".into())).unwrap();
        let start_offset = log.len();
        let client = Client::connect(endpoint()).await.unwrap();
        client
            .close("fixture link lost: event stream interrupted")
            .await
            .unwrap();
        log.wait_for(&[
            "v5 peer closed the connection",
            "code=Some(1000)",
            "reason=\"other\"",
        ])
        .await;
        assert!(
            !log.since(start_offset)
                .contains("fixture link lost: event stream interrupted"),
            "free-text peer close reasons must be redacted to fixed labels"
        );
        let labelled = Client::connect(endpoint()).await.unwrap();
        labelled.close("client_closed").await.unwrap();
        log.wait_for(&[
            "v5 peer closed the connection",
            "code=Some(1000)",
            "reason=\"client_closed\"",
        ])
        .await;
        let _connected = Client::connect(endpoint()).await.unwrap();
        server.shutdown().await.unwrap();
        log.wait_for(&["closing v5 connection", "code=1012"]).await;
    })
    .await
    .unwrap();
}

#[compio::test]
async fn native_client_connects_over_webtransport_with_pinned_certificate_and_setup_token() {
    timeout(Duration::from_secs(120), async {
        let server = start(
            services(LocalAuth::with_password("secret"), false),
            standard().unwrap(),
        )
        .await;
        let origin = format!("http://{}", server.address());
        assert!(matches!(
            Client::connect(Endpoint::explicit(&origin, Some("wrong".into())).unwrap()).await,
            Err(Error::Authentication)
        ));
        let client = Client::connect(Endpoint::explicit(&origin, Some("secret".into())).unwrap())
            .await
            .unwrap();
        assert_eq!(client.source_epoch(), "source-epoch-test");
        assert_eq!(client.password(), Some("secret"));
        let request = || from_json(parse_json("{}").unwrap());
        for batch in 0..CALLS / 10 {
            let calls = (0..10).map(|_| client.call("health.get", Scope::Machine, request()));
            for result in futures_util::future::join_all(calls).await {
                result.unwrap_or_else(|error| panic!("batch {batch}: {error}"));
            }
        }
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn native_client_burst_exceeding_pending_requests_queues_and_completes() {
    timeout(Duration::from_secs(60), async {
        let server = start(
            services(LocalAuth::with_password("secret"), false),
            standard().unwrap(),
        )
        .await;
        let origin = format!("http://{}", server.address());
        let client = Client::connect(Endpoint::explicit(&origin, Some("secret".into())).unwrap())
            .await
            .unwrap();
        let request = || from_json(parse_json("{}").unwrap());
        let burst = ycoding_protocol::limits::PENDING_REQUESTS as usize + 16;
        let calls = (0..burst).map(|_| client.call("health.get", Scope::Machine, request()));
        for (index, result) in futures_util::future::join_all(calls)
            .await
            .into_iter()
            .enumerate()
        {
            result.unwrap_or_else(|error| panic!("burst call {index} failed: {error}"));
        }
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}
