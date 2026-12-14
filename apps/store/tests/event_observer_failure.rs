use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use ycoding_store::{Options, Store, native, session};

#[test]
fn failed_observers_are_removed_without_interrupting_publication() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        ycoding_store::Metadata::new([3; 16], 1),
    )
    .unwrap();
    let retired = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let retired_commit = Arc::new(AtomicUsize::new(0));
    let failed_commit = Arc::new(AtomicUsize::new(0));
    let active_commit = Arc::new(AtomicUsize::new(0));
    let count = retired_commit.clone();
    let _obs1 = store.observe_commits(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        false
    });
    let count = failed_commit.clone();
    let _obs2 = store.observe_commits(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        panic!("commit observer failure");
    });
    let count = active_commit.clone();
    let _obs3 = store.observe_commits(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        true
    });
    let count = retired.clone();
    let _obs4 = store.observe_events(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        false
    });
    let count = failed.clone();
    let _obs5 = store.observe_events(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        panic!("observer failure");
    });
    let count = active.clone();
    let _obs6 = store.observe_events(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        true
    });
    for id in ["one", "two"] {
        store
            .submit(move |tx| {
                session::append(
                    tx,
                    &session::NewEvent {
                        id: id.into(),
                        aggregate_id: "session".into(),
                        created: 1,
                        type_: "test.event.1".into(),
                        data: ycoding_schema::JsonValue::Null,
                    },
                    None,
                )
            })
            .unwrap()
            .wait()
            .unwrap();
    }
    assert!(store.drain_observers(std::time::Duration::from_secs(2)));
    assert_eq!(retired.load(Ordering::SeqCst), 1);
    assert_eq!(failed.load(Ordering::SeqCst), 1);
    assert_eq!(active.load(Ordering::SeqCst), 2);
    assert_eq!(retired_commit.load(Ordering::SeqCst), 1);
    assert_eq!(failed_commit.load(Ordering::SeqCst), 1);
    assert_eq!(active_commit.load(Ordering::SeqCst), 2);
    assert!(!store.is_fenced());
    store.shutdown().unwrap();
}
