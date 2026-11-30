mod support;

use std::time::Duration;
use support::*;
use tokio::time::timeout;
use ycoding_client::{Client, Endpoint, Error, Scope, from_json};
use ycoding_core::ycoding_schema::parse_json;
use ycoding_runtime::{LocalAuth, standard};

const CALLS: usize = 100;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
