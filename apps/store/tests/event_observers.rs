use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use ycoding_store::{Error, Options, Store, native, session};

fn event(id: &str) -> session::NewEvent {
    session::NewEvent {
        id: id.into(),
        aggregate_id: "session".into(),
        created: 1,
        type_: "test.event.1".into(),
        data: ycoding_schema::JsonValue::Null,
    }
}

#[test]
fn event_observer_registration_during_publication_preserves_commit_order() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        ycoding_store::Metadata::new([1; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let weak = client.downgrade();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let first_observed = observed.clone();
    let handles = Arc::new(Mutex::new(Vec::new()));
    let registration_handles = handles.clone();
    let (completed, result) = mpsc::channel();
    client.observe_events(move |events| {
        first_observed.lock().unwrap().push((
            "first",
            events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        ));
        if events[0].seq == 0 {
            let client = weak.upgrade().unwrap();
            let snapshot = client.snapshot().unwrap();
            let committed = session::latest_sequence(&snapshot, &"session".into()).unwrap();
            let reentrant = matches!(client.submit(|_| Ok(())), Err(Error::Reentrant));
            let (registered, registration) = mpsc::channel();
            let other_client = client.clone();
            let other_observed = first_observed.clone();
            let handle = std::thread::spawn(move || {
                other_client.observe_events(move |events| {
                    other_observed
                        .lock()
                        .unwrap()
                        .push(("concurrent", events.iter().map(|event| event.seq).collect()));
                    true
                });
                let _ = registered.send(());
            });
            registration_handles.lock().unwrap().push(handle);
            let registered_in_callback = registration.recv_timeout(Duration::from_secs(2)).is_ok();
            if registered_in_callback {
                let direct_observed = first_observed.clone();
                client.observe_events(move |events| {
                    direct_observed
                        .lock()
                        .unwrap()
                        .push(("direct", events.iter().map(|event| event.seq).collect()));
                    true
                });
            }
            completed
                .send((committed, reentrant, registered_in_callback))
                .unwrap();
        }
        true
    });
    client
        .submit(|tx| {
            session::append(tx, &event("one"), None)?;
            session::append(tx, &event("two"), None)?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let outcome = result.recv_timeout(Duration::from_secs(5)).unwrap();
    for handle in handles.lock().unwrap().drain(..) {
        handle.join().unwrap();
    }
    assert_eq!(outcome, (1, true, true));
    assert!(matches!(
        client
            .submit(|tx| session::append(
                tx,
                &event("one"),
                Some(&session::Replay {
                    seq: 0,
                    owner_id: None,
                    strict_owner: true,
                }),
            ))
            .unwrap()
            .wait()
            .unwrap(),
        session::Append::Replayed(_)
    ));
    assert!(matches!(
        client
            .submit(|tx| {
                session::append(tx, &event("aborted"), None)?;
                Err::<(), _>(Error::Rejected("rollback"))
            })
            .unwrap()
            .wait(),
        Err(Error::Rejected("rollback"))
    ));
    assert_eq!(*observed.lock().unwrap(), vec![("first", vec![0, 1])]);
    client
        .submit(|tx| {
            session::append(tx, &event("three"), None)?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        *observed.lock().unwrap(),
        vec![
            ("first", vec![0, 1]),
            ("first", vec![2]),
            ("concurrent", vec![2]),
            ("direct", vec![2]),
        ]
    );
    store.shutdown().unwrap();
}

#[test]
fn commit_observer_registration_during_event_commit_does_not_block_publication() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        ycoding_store::Metadata::new([2; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let weak = client.downgrade();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let commit_calls = calls.clone();
    let handles = Arc::new(Mutex::new(Vec::new()));
    let registration_handles = handles.clone();
    let (completed, result) = mpsc::channel();
    client.observe_commits(move |_| {
        let first = {
            let mut calls = commit_calls.lock().unwrap();
            let first = calls.is_empty();
            calls.push("first");
            first
        };
        if first {
            let client = weak.upgrade().unwrap();
            let (registered, registration) = mpsc::channel();
            let other_calls = commit_calls.clone();
            let other_client = client.clone();
            let handle = std::thread::spawn(move || {
                other_client.observe_commits(move |_| {
                    other_calls.lock().unwrap().push("concurrent");
                    true
                });
                let _ = registered.send(());
            });
            registration_handles.lock().unwrap().push(handle);
            let registered_in_callback = registration.recv_timeout(Duration::from_secs(2)).is_ok();
            if registered_in_callback {
                let direct_calls = commit_calls.clone();
                client.observe_commits(move |_| {
                    direct_calls.lock().unwrap().push("direct");
                    true
                });
            }
            completed.send(registered_in_callback).unwrap();
        }
        true
    });
    let event_calls = calls.clone();
    client.observe_events(move |_| {
        event_calls.lock().unwrap().push("event");
        true
    });
    client
        .submit(|tx| session::append(tx, &event("one"), None))
        .unwrap()
        .wait()
        .unwrap();
    let outcome = result.recv_timeout(Duration::from_secs(5)).unwrap();
    for handle in handles.lock().unwrap().drain(..) {
        handle.join().unwrap();
    }
    assert!(outcome);
    client
        .submit(|tx| session::append(tx, &event("two"), None))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["first", "event", "first", "concurrent", "direct", "event"]
    );
    store.shutdown().unwrap();
}
