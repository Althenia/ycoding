use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use ycoding_core::resources::{
    credential,
    model::quota::{Endpoints, Service},
};
use ycoding_schema::{DomainDecode, location, parse_json, schema::NonNegativeInt};
use ycoding_store::{Metadata, Options, Store, native};

#[compio::test]
async fn repeated_refresh_requests_coalesce_until_publication() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([40; 16], 1),
    )
    .unwrap();
    let service = Service::new(
        credential::Service::new(store.client()),
        Endpoints::default(),
    )
    .unwrap();
    let location =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();
    service.request_preparation(&location, 2).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let _observation = service.observe_changes(move || {
        observed.fetch_add(1, Ordering::SeqCst);
        true
    });
    service.request_refresh(&location, 2).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    for _ in 0..8 {
        service.request_refresh(&location, 2).unwrap();
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let views = ycoding_core::usage_view::Service::new(
        ycoding_core::session::store::Service::new(store.client()),
        None,
    );
    assert!(
        service
            .publish(&views, &location, 2, &[], NonNegativeInt::new(1).unwrap())
            .await
            .unwrap()
    );
    service.request_refresh(&location, 2).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn first_refresh_requests_one_preparation_wake() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([43; 16], 1),
    )
    .unwrap();
    let service = Service::new(
        credential::Service::new(store.client()),
        Endpoints::default(),
    )
    .unwrap();
    let location =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let _observation = service.observe_changes(move || {
        observed.fetch_add(1, Ordering::SeqCst);
        true
    });
    service.request_refresh(&location, 2).unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    service.shutdown().await.unwrap();
}
