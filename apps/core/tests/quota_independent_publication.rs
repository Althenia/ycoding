use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_core::{
    resources::{credential, model::quota},
    session::store,
    usage_view,
};
use ycoding_schema::{provider, schema::NonNegativeInt};

#[allow(dead_code)]
#[path = "quota_support/mod.rs"]
mod quota_support;
#[allow(dead_code)]
#[path = "report_support/mod.rs"]
mod report_support;

use quota_support::{Endpoint, Reply, account, location, settle};

const NOW: i64 = 1_800_000_000_000;
const LABELS: [&str; 5] = [
    "Account A",
    "Account B",
    "Account C",
    "Account D",
    "Account E",
];

fn available(publication: &quota::forecast::Publication) -> BTreeSet<String> {
    publication
        .providers
        .iter()
        .filter(|snapshot| snapshot.status.as_str() == Some("available"))
        .filter_map(|snapshot| snapshot.profile.as_ref()?.to_utf8().ok())
        .collect()
}

async fn publish_until(
    service: &quota::Service,
    views: &usage_view::Service,
    expected: &[&str],
    reason: &str,
) -> Arc<quota::forecast::Publication> {
    let location = location("/synthetic/limits");
    let started = Instant::now();
    let expected = expected.iter().map(|label| (*label).to_owned()).collect();
    loop {
        let _ = ycoding_core::exec::timeout(
            Duration::from_secs(1),
            service.publish(
                views,
                &location,
                1,
                &[provider::Id("openai".into())],
                NonNegativeInt::new(NOW).unwrap(),
            ),
        )
        .await;
        if let Ok(Some(publication)) = service.read_prepared(&location, 1)
            && available(&publication) == expected
        {
            return publication;
        }
        assert!(started.elapsed() < Duration::from_secs(5), "{reason}");
        ycoding_core::exec::sleep(Duration::from_millis(25)).await;
    }
}

async fn held_provider_does_not_hold_the_others(with_accounting: bool) {
    let store = quota_support::store(if with_accounting { 61 } else { 62 });
    let client = store.client();
    let _reports = with_accounting.then(|| report_support::start(client.clone()));
    let credentials = credential::Service::new(client.clone());
    for (index, label) in LABELS.iter().enumerate() {
        account(
            &credentials,
            &format!("cred_{index}"),
            label,
            &format!("tok-{index}"),
        )
        .await;
    }
    let endpoint = Endpoint::start().await;
    endpoint.reply("tok-0", Reply::Hold);
    let service = quota::Service::new(credentials, endpoint.endpoints()).unwrap();
    let service = if with_accounting {
        service.with_store(client.clone())
    } else {
        service
    };
    let changes = Arc::new(AtomicUsize::new(0));
    let observed = changes.clone();
    let _observation = service.observe_changes(move || {
        observed.fetch_add(1, Ordering::SeqCst);
        true
    });
    let views = usage_view::Service::new(store::Service::new(client.clone()), None);

    let publication = publish_until(
        &service,
        &views,
        &LABELS[1..],
        "the other providers and the fifth must publish while the first is held",
    )
    .await;
    assert_eq!(
        endpoint.held("tok-0"),
        1,
        "the first provider is still held"
    );
    assert_eq!(endpoint.calls("tok-4"), 1);
    assert!(changes.load(Ordering::SeqCst) >= 4);
    assert!(
        publication.accounting_revision.is_none()
            && publication.backend.local_rates.is_none()
            && publication.location.local_rates.is_none(),
        "a forecast without matching local accounting carries no local rates"
    );

    endpoint.release("tok-0");
    publish_until(
        &service,
        &views,
        &LABELS,
        "the released provider publishes on its own",
    )
    .await;
    assert_eq!(endpoint.total_calls(), 5, "one check per account");
    settle().await;
    service.shutdown().await.unwrap();
    endpoint.close().await;
}

#[compio::test]
async fn provider_limits_publish_without_local_accounting() {
    held_provider_does_not_hold_the_others(false).await;
}

#[compio::test]
async fn provider_limits_publish_while_local_accounting_is_held() {
    held_provider_does_not_hold_the_others(true).await;
}
