use std::sync::{
    Arc, Barrier, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};
use std::time::Duration;
use ycoding_core::resources::{
    credential,
    model::quota::{Endpoints, Service},
};
use ycoding_schema::{
    DomainDecode, location, parse_json, provider, provider_usage, schema::NonNegativeInt,
};
use ycoding_store::{Metadata, Options, Store, native};

#[compio::test]
async fn simultaneous_expired_reads_issue_one_preparation_wake() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([39; 16], 1),
    )
    .unwrap();
    let service = Service::new(
        credential::Service::new(store.client()),
        Endpoints::default(),
    )
    .unwrap();
    let views = ycoding_core::usage_view::Service::new(
        ycoding_core::session::store::Service::new(store.client()),
        None,
    );
    let provider = provider::Id("anthropic".into());
    service
        .observe(
            provider_usage::Observation {
                provider_id: provider.clone(),
                label: "Anthropic".into(),
                source: "response_headers".into(),
                stability: "observed".into(),
                observed_at: NonNegativeInt::new(1_000).unwrap(),
                windows: vec![provider_usage::Window {
                    group: None,
                    id: "weekly".into(),
                    label: "Weekly".into(),
                    unit: "percent".into(),
                    used: Some(100.0),
                    limit: None,
                    remaining: None,
                    unlimited: None,
                    reset_at: Some(NonNegativeInt::new(1_250).unwrap()),
                    period_seconds: None,
                }],
            },
            None,
        )
        .unwrap();
    let location =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();
    assert!(service.prepared(&location, 4).unwrap().is_none());
    assert!(
        service
            .publish(
                &views,
                &location,
                4,
                &[provider],
                NonNegativeInt::new(1_000).unwrap()
            )
            .await
            .unwrap()
    );
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let unlocked = Arc::new(AtomicBool::new(false));
    let observed_unlocked = unlocked.clone();
    let workers = Arc::new(Mutex::new(Vec::new()));
    let observer_workers = workers.clone();
    let observer_service = service.clone();
    let observer_location = location.clone();
    let _observation = service.observe_changes(move || {
        observed.fetch_add(1, Ordering::SeqCst);
        let (sent, received) = mpsc::sync_channel(1);
        let service = observer_service.clone();
        let location = observer_location.clone();
        let worker = std::thread::spawn(move || {
            sent.send(service.requested(&location, 4)).unwrap();
        });
        observed_unlocked.store(
            received.recv_timeout(Duration::from_secs(1)) == Ok(true),
            Ordering::SeqCst,
        );
        observer_workers.lock().unwrap().push(worker);
        false
    });
    ycoding_core::exec::sleep(Duration::from_millis(255)).await;
    let barrier = Arc::new(Barrier::new(9));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let barrier = barrier.clone();
            let service = service.clone();
            let location = location.clone();
            scope.spawn(move || {
                barrier.wait();
                assert!(service.prepared(&location, 4).unwrap().is_none());
            });
        }
        barrier.wait();
    });
    for worker in workers.lock().unwrap().drain(..) {
        worker.join().unwrap();
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(unlocked.load(Ordering::SeqCst));
    service.shutdown().await.unwrap();
}
