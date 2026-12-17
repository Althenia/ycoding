use std::time::{Duration, Instant};
use ycoding_core::{
    resources::{credential, model::quota},
    session::store,
    usage_view,
};
use ycoding_schema::{provider, schema::NonNegativeInt};

#[allow(dead_code)]
#[path = "quota_support/mod.rs"]
mod quota_support;

use quota_support::{Endpoint, Reply, account, location, settle};

const NOW: i64 = 1_800_000_000_000;

struct Fixture {
    endpoint: Endpoint,
    service: quota::Service,
    views: usage_view::Service,
    _store: ycoding_core::ycoding_store::Store,
}

async fn fixture(seed: u8, held: &[&str]) -> Fixture {
    let store = quota_support::store(seed);
    let client = store.client();
    let credentials = credential::Service::new(client.clone());
    for index in 0..3 {
        account(
            &credentials,
            &format!("cred_{index}"),
            &format!("Account {index}"),
            &format!("tok-{index}"),
        )
        .await;
    }
    let endpoint = Endpoint::start().await;
    for token in held {
        endpoint.reply(token, Reply::Hold);
    }
    let service = quota::Service::new(credentials, endpoint.endpoints()).unwrap();
    let views = usage_view::Service::new(store::Service::new(client), None);
    Fixture {
        endpoint,
        service,
        views,
        _store: store,
    }
}

async fn publish(
    service: &quota::Service,
    views: &usage_view::Service,
    directory: &str,
    providers: &[&str],
) {
    let providers = providers
        .iter()
        .map(|id| provider::Id((*id).into()))
        .collect::<Vec<_>>();
    let _ = service
        .publish(
            views,
            &location(directory),
            1,
            &providers,
            NonNegativeInt::new(NOW).unwrap(),
        )
        .await;
}

async fn until(deadline: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while !ready() {
        if started.elapsed() > deadline {
            return false;
        }
        ycoding_core::exec::sleep(Duration::from_millis(10)).await;
    }
    true
}

#[compio::test]
async fn a_location_stalled_on_its_provider_does_not_delay_an_independent_location() {
    let fixture = fixture(81, &["tok-0"]).await;
    let stalled = ycoding_core::exec::spawn_local({
        let service = fixture.service.clone();
        let views = fixture.views.clone();
        async move { publish(&service, &views, "/synthetic/a", &["openai"]).await }
    });
    assert!(
        until(Duration::from_secs(2), || fixture.endpoint.held("tok-0")
            == 1)
        .await,
        "the first Location reaches the held account"
    );
    let independent = location("/synthetic/b");
    publish(&fixture.service, &fixture.views, "/synthetic/b", &[]).await;
    assert!(
        fixture
            .service
            .read_prepared(&independent, 1)
            .unwrap()
            .is_some(),
        "the independent Location publishes while the first is held"
    );
    assert_eq!(fixture.endpoint.held("tok-0"), 1);
    fixture.endpoint.release("tok-0");
    stalled.await.unwrap();
    settle().await;
    fixture.service.shutdown().await.unwrap();
    fixture.endpoint.close().await;
}

#[compio::test]
async fn locations_sharing_accounts_poll_each_account_once() {
    let fixture = fixture(83, &[]).await;
    futures_util::future::join3(
        publish(
            &fixture.service,
            &fixture.views,
            "/synthetic/a",
            &["openai"],
        ),
        publish(
            &fixture.service,
            &fixture.views,
            "/synthetic/b",
            &["openai"],
        ),
        publish(
            &fixture.service,
            &fixture.views,
            "/synthetic/c",
            &["openai"],
        ),
    )
    .await;
    for token in ["tok-0", "tok-1", "tok-2"] {
        assert_eq!(fixture.endpoint.calls(token), 1, "{token} polled once");
    }
    settle().await;
    fixture.service.shutdown().await.unwrap();
    fixture.endpoint.close().await;
}

#[compio::test]
async fn retiring_publications_releases_a_stalled_location_and_its_connection() {
    let fixture = fixture(84, &["tok-0"]).await;
    let service = fixture.service.clone();
    let stalled = std::pin::pin!(publish(
        &fixture.service,
        &fixture.views,
        "/synthetic/a",
        &["openai"]
    ));
    let retire = async {
        assert!(
            until(Duration::from_secs(2), || fixture.endpoint.held("tok-0")
                == 1)
            .await,
            "the Location reaches the held account"
        );
        service.retire_publications();
    };
    let released = ycoding_core::exec::timeout(
        Duration::from_secs(3),
        futures_util::future::join(stalled, retire),
    )
    .await;
    assert!(released.is_ok(), "retirement releases the stalled publish");
    assert!(
        until(Duration::from_secs(2), || fixture.endpoint.closed() == 1).await,
        "the held provider connection is closed"
    );
    fixture.endpoint.close().await;
}

#[compio::test]
async fn replacing_a_location_generation_cancels_the_old_poll_even_at_the_same_path() {
    let fixture = fixture(85, &["tok-0"]).await;
    let old = ycoding_core::exec::spawn_local({
        let service = fixture.service.clone();
        let views = fixture.views.clone();
        async move { publish(&service, &views, "/synthetic/a", &["openai"]).await }
    });
    assert!(
        until(Duration::from_secs(2), || fixture.endpoint.held("tok-0")
            == 1)
        .await
    );
    let owner = location("/synthetic/a");
    fixture.service.retain_publications(&[(owner.clone(), 2)]);
    let released = ycoding_core::exec::timeout(Duration::from_secs(2), old).await;
    let closed = until(Duration::from_secs(2), || fixture.endpoint.closed() == 1).await;
    fixture.endpoint.release("tok-0");
    fixture.service.shutdown().await.unwrap();
    fixture.endpoint.close().await;
    assert!(
        matches!(released, Ok(Ok(()))),
        "a superseded generation still holds a worker"
    );
    assert!(
        closed,
        "a retired sole owner retained its provider connection"
    );
}

#[compio::test]
async fn an_auxiliary_rpc_stall_leaves_an_independent_location_and_prepared_reads_available() {
    use ycoding_core::resources::config::{Configuration, LoadOptions, Roots};
    let fixture = fixture(86, &[]).await;
    let root = std::env::temp_dir().join(format!("quota-aux-hold-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let marker = root.join("held");
    let script = r#"const fs=require('fs');const marker=process.argv[1];let buf='';for await(const chunk of Bun.stdin.stream()){buf+=new TextDecoder().decode(chunk);while(buf.includes('\n')){const i=buf.indexOf('\n');const q=JSON.parse(buf.slice(0,i));buf=buf.slice(i+1);if(q.method==='initialized')continue;if(q.method==='initialize'){console.log(JSON.stringify({id:q.id,result:{}}));continue}if(q.method!=='account/rateLimits/read'||q.params.excludeResetCreditDetails!==true)process.exit(2);fs.writeFileSync(marker,'held');while(fs.existsSync(marker))await Bun.sleep(10);console.log(JSON.stringify({id:q.id,result:{primary:{usedPercent:5}}}));}}"#;
    let config = Configuration::load(LoadOptions {
        directory:root.clone(), roots:Roots::development(&root).unwrap(),project:false,file:None,
        content:Some(serde_json::json!({"provider_usage":{"codex_app_server":{"command":"bun","args":["-e",script,marker]}}}).to_string()),env:Default::default(),
    }).unwrap();
    assert!(config.diagnostics.is_empty());
    let service = fixture.service.clone().with_configuration(&config).unwrap();
    let stalled = ycoding_core::exec::spawn_local({
        let service = service.clone();
        let views = fixture.views.clone();
        async move { publish(&service, &views, "/synthetic/a", &["openai"]).await }
    });
    assert!(until(Duration::from_secs(2), || marker.exists()).await);
    let b = location("/synthetic/b");
    publish(&service, &fixture.views, "/synthetic/b", &[]).await;
    assert!(service.read_prepared(&b, 1).unwrap().is_some());
    assert!(!stalled.is_finished());
    std::fs::remove_file(marker).unwrap();
    stalled.await.unwrap();
    assert!(service.auxiliary_errors().unwrap().is_empty());
    service.shutdown().await.unwrap();
    fixture.endpoint.close().await;
    std::fs::remove_dir_all(root).unwrap();
}
