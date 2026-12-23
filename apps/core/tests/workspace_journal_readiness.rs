use ycoding_core::session::{store::Service, workspace_view::Readiness};
use ycoding_store::{
    Metadata, Options, Store,
    analytics::facts,
    native::{self, DatabaseKind},
};

#[test]
fn pending_canonical_seed_is_not_an_empty_ready_workspace() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(DatabaseKind::Core),
        Metadata::new([13; 16], 1),
    )
    .unwrap();
    while !ycoding_store::usage_cells::maintain(&store).unwrap() {}
    let service = Service::new(store.client());
    store
        .submit(|tx| tx.put::<facts::BackfillTable>(&facts::Backfill::default()))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        service.workspace_readiness().unwrap(),
        Readiness::NotMaterialized
    );
    assert!(!service.views_current().unwrap());
    assert!(service.workspaces(false).is_err());
    assert!(service.workspace(&"absent".into()).is_err());
    while facts::seed_batch(&store).unwrap() == ycoding_store::analytics::Maintenance::Pending {}
    assert_eq!(service.workspace_readiness().unwrap(), Readiness::Ready);
    assert!(service.views_current().unwrap());
    store.shutdown().unwrap();
}

#[compio::test]
async fn family_backfill_and_validation_completion_wake_pending_inventory() {
    use maitake_sync::WaitQueue;
    use std::{sync::Arc, time::Duration};
    use ycoding_core::exec::timeout;
    use ycoding_store::usage_cells;
    let directory =
        std::env::temp_dir().join(format!("ycoding-view-validation-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("store.redb");
    let catalog = native::catalog(DatabaseKind::Core);
    let store =
        Store::initialize(&path, Options::core(), catalog, Metadata::new([15; 16], 1)).unwrap();
    {
        let service = Service::new(store.client());
        assert!(!service.views_current().unwrap());
        assert!(!usage_cells::maintain(&store).unwrap());
        assert!(!service.views_current().unwrap());
        let wake = Arc::new(WaitQueue::new());
        let _subscription = service
            .wake_on_view_progress(Arc::downgrade(&wake))
            .unwrap();
        timeout(Duration::from_secs(1), wake.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(usage_cells::maintain(&store).unwrap());
        timeout(Duration::from_secs(1), wake.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(service.views_current().unwrap());
    }
    store.shutdown().unwrap();
    let store = Store::open(&path, Options::core(), catalog).unwrap();
    {
        let service = Service::new(store.client());
        assert!(!service.views_current().unwrap());
        let wake = Arc::new(WaitQueue::new());
        let _subscription = service
            .wake_on_view_progress(Arc::downgrade(&wake))
            .unwrap();
        assert!(usage_cells::maintain(&store).unwrap());
        timeout(Duration::from_secs(1), wake.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(service.views_current().unwrap());
    }
    store.shutdown().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn usage_rebuild_at_high_water_withholds_combined_view_progress() {
    use ycoding_store::{usage_cells, workspace_view};
    let store = Store::disposable(
        Options::core(),
        native::catalog(DatabaseKind::Core),
        Metadata::new([14; 16], 1),
    )
    .unwrap();
    let service = Service::new(store.client());
    store
        .submit(|tx| {
            facts::append(tx, "analytics.purge", Vec::new(), facts::Change::Purge).map(drop)
        })
        .unwrap()
        .wait()
        .unwrap();
    workspace_view::consume(&store).unwrap();
    usage_cells::consume(&store).unwrap();
    assert_eq!(
        facts::retire_batch(&store, 1, None, |_| Ok(u64::MAX)).unwrap(),
        facts::Retirement::Retired(1)
    );
    store
        .submit(|tx| facts::rewind(tx, usage_cells::CONSUMER))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(usage_cells::consume(&store).unwrap().position.behind(), 0);
    assert!(!service.views_current().unwrap());
    while !usage_cells::maintain(&store).unwrap() {}
    assert!(service.views_current().unwrap());
    store.shutdown().unwrap();
}
