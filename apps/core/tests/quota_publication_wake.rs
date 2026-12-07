use ycoding_core::resources::{
    credential,
    model::quota::{Endpoints, Service},
};
use ycoding_schema::{DomainDecode, location, parse_json, schema::NonNegativeInt};
use ycoding_store::{Metadata, Options, Store, native};

#[compio::test]
async fn stale_generation_cannot_retire_current_quota_demand_or_publication() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([38; 16], 1),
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
    let location =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();
    assert!(service.prepared(&location, 8).unwrap().is_none());
    assert!(
        service
            .publish(&views, &location, 8, &[], NonNegativeInt::new(1).unwrap())
            .await
            .unwrap()
    );
    assert!(service.prepared(&location, 8).unwrap().is_some());
    assert!(!service.requested(&location, 7));
    assert!(service.requested(&location, 8));
    assert!(service.prepared(&location, 8).unwrap().is_some());
    assert!(service.prepared(&location, 7).unwrap().is_none());
    assert!(service.requested(&location, 8));
    assert!(service.prepared(&location, 8).unwrap().is_some());
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn stale_preparation_cannot_replace_current_demand() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([42; 16], 1),
    )
    .unwrap();
    let service = Service::new(
        credential::Service::new(store.client()),
        Endpoints::default(),
    )
    .unwrap();
    let location =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();
    service.request_preparation(&location, 8).unwrap();
    service.request_preparation(&location, 7).unwrap();
    assert!(service.requested(&location, 8));
    assert!(service.prepared(&location, 7).unwrap().is_none());
    assert!(service.requested(&location, 8));
    service.shutdown().await.unwrap();
}
