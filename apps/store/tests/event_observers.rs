use std::sync::atomic::{AtomicUsize, Ordering};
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
    let _first = client.observe_events(move |events| {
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
                other_client
                    .observe_events(move |events| {
                        other_observed
                            .lock()
                            .unwrap()
                            .push(("concurrent", events.iter().map(|event| event.seq).collect()));
                        true
                    })
                    .detach();
                let _ = registered.send(());
            });
            registration_handles.lock().unwrap().push(handle);
            let registered_in_callback = registration.recv_timeout(Duration::from_secs(2)).is_ok();
            if registered_in_callback {
                let direct_observed = first_observed.clone();
                client
                    .observe_events(move |events| {
                        direct_observed
                            .lock()
                            .unwrap()
                            .push(("direct", events.iter().map(|event| event.seq).collect()));
                        true
                    })
                    .detach();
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
    assert!(client.drain_observers(Duration::from_secs(2)));
    {
        let observed = observed.lock().unwrap();
        assert_eq!(observed.len(), 4);
        assert_eq!(observed[0], ("first", vec![0, 1]));
        for name in ["first", "concurrent", "direct"] {
            assert!(observed[1..].contains(&(name, vec![2])));
        }
    }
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
    let _first = client.observe_commits(move |_| {
        let first = {
            let mut calls = commit_calls.lock().unwrap();
            let first = !calls.contains(&"first");
            calls.push("first");
            first
        };
        if first {
            let client = weak.upgrade().unwrap();
            let (registered, registration) = mpsc::channel();
            let other_calls = commit_calls.clone();
            let other_client = client.clone();
            let handle = std::thread::spawn(move || {
                other_client
                    .observe_commits(move |_| {
                        other_calls.lock().unwrap().push("concurrent");
                        true
                    })
                    .detach();
                let _ = registered.send(());
            });
            registration_handles.lock().unwrap().push(handle);
            let registered_in_callback = registration.recv_timeout(Duration::from_secs(2)).is_ok();
            if registered_in_callback {
                let direct_calls = commit_calls.clone();
                client
                    .observe_commits(move |_| {
                        direct_calls.lock().unwrap().push("direct");
                        true
                    })
                    .detach();
            }
            completed.send(registered_in_callback).unwrap();
        }
        true
    });
    let event_calls = calls.clone();
    let _events = client.observe_events(move |_| {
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
    assert!(client.drain_observers(Duration::from_secs(2)));
    let mut calls = calls.lock().unwrap().clone();
    calls.sort_unstable();
    assert_eq!(
        calls,
        ["concurrent", "direct", "event", "event", "first", "first"]
    );
    store.shutdown().unwrap();
}

#[test]
fn idle_observer_destructor_does_not_own_shutdown() {
    struct Capture(Mutex<mpsc::Receiver<()>>);
    impl Drop for Capture {
        fn drop(&mut self) {
            let _ = self.0.lock().unwrap().recv_timeout(Duration::from_secs(5));
        }
    }
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        ycoding_store::Metadata::new([3; 16], 1),
    )
    .unwrap();
    let (release, held) = mpsc::channel();
    let capture = Capture(Mutex::new(held));
    let _observation = store.observe_events(move |_| {
        let _ = &capture;
        true
    });
    let start = std::time::Instant::now();
    store.shutdown().unwrap();
    drop(release);
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn late_observer_progresses_after_idle_workers_have_retired() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        ycoding_store::Metadata::new([3; 16], 1),
    )
    .unwrap();
    let (entered, waiting) = mpsc::sync_channel(1);
    let (release, held) = mpsc::sync_channel(1);
    let held = Mutex::new(held);
    let _early = store.observe_events(move |_| {
        entered.send(()).unwrap();
        let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(15));
        false
    });
    store
        .submit(|tx| session::append(tx, &event("early"), None))
        .unwrap()
        .wait()
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    let (send, seen) = mpsc::sync_channel(1);
    let _late = store.observe_events(move |batch| send.send(batch[0].id.clone()).is_ok());
    assert!(matches!(
        seen.recv_timeout(Duration::from_secs(6)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    store
        .submit(|tx| session::append(tx, &event("late"), None))
        .unwrap()
        .wait()
        .unwrap();
    let result = seen.recv_timeout(Duration::from_secs(1));
    release.send(()).unwrap();
    assert_eq!(result.unwrap(), "late".into());
    store.shutdown().unwrap();
}

#[test]
fn stalled_observers_do_not_gate_receipts_or_other_observers() {
    for stall_commit in [false, true] {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            ycoding_store::Metadata::new([3; 16], 1),
        )
        .unwrap();
        let (entered, waiting) = mpsc::sync_channel(1);
        let (release, held) = mpsc::sync_channel(1);
        let held = Mutex::new(held);
        let stall = move || {
            entered.send(()).unwrap();
            let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(5));
            false
        };
        let _stall = if stall_commit {
            store.observe_commits(move |_| stall())
        } else {
            store.observe_events(move |_| stall())
        };
        let (send, seen) = mpsc::sync_channel(2);
        let _healthy = store.observe_events(move |batch| send.send(batch[0].id.clone()).is_ok());
        let first = store
            .submit(|tx| session::append(tx, &event("first"), None))
            .unwrap();
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = std::time::Instant::now();
        let second = store
            .submit(|tx| {
                let mut other = event("second");
                other.aggregate_id = "other".into();
                session::append(tx, &other, None)
            })
            .unwrap();
        let progress = second.wait_timeout(Duration::from_secs(1));
        let receipt_us = started.elapsed().as_micros();
        let healthy = seen.recv_timeout(Duration::from_secs(1));
        let sibling = seen.recv_timeout(Duration::from_secs(1));
        eprintln!(
            "stall_commit={stall_commit} receipt_us={receipt_us} sibling_delivery_us={}",
            started.elapsed().as_micros()
        );
        let _ = release.send(());
        assert!(
            matches!(progress, Some(Ok(_))),
            "unrelated receipt waited for observer"
        );
        assert_eq!(healthy.unwrap(), "first".into());
        assert_eq!(sibling.unwrap(), "second".into());
        first.wait().unwrap();
        store.shutdown().unwrap();
    }
}

#[test]
fn observer_overload_signals_a_gap_and_the_log_recovers_the_acknowledged_suffix() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        ycoding_store::Metadata::new([4; 16], 1),
    )
    .unwrap();
    let (entered, waiting) = mpsc::sync_channel(1);
    let (release, held) = mpsc::sync_channel(1);
    let (gap, gaps) = mpsc::sync_channel(1);
    let _observation = store
        .observe_event_batches(
            move |batch| {
                if batch[0].seq == 0 {
                    entered.send(()).unwrap();
                    held.recv_timeout(Duration::from_secs(10)).unwrap();
                }
                true
            },
            move || gap.try_send(()).unwrap(),
        )
        .unwrap();
    store
        .submit(|tx| session::append(tx, &event("zero"), None))
        .unwrap()
        .wait()
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    for batch in 0..42 {
        store
            .submit(move |tx| {
                for index in batch * 100 + 1..=batch * 100 + 100 {
                    session::append(tx, &event(&format!("evt_{index}")), None)?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    }
    release.send(()).unwrap();
    gaps.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(store.drain_observers(Duration::from_secs(2)));
    let snapshot = store.snapshot().unwrap();
    assert_eq!(
        session::latest_sequence(&snapshot, &"session".into()).unwrap(),
        4200
    );
    for index in 1..=4200 {
        let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(
            &format!("evt_{index}").into(),
        )]);
        assert_eq!(
            snapshot
                .get::<session::EventTable>(&key)
                .unwrap()
                .unwrap()
                .seq,
            index
        );
    }
    drop(snapshot);
    store.shutdown().unwrap();
}

#[test]
fn a_burst_of_small_commits_behind_a_busy_observer_is_delivered_without_a_gap() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        ycoding_store::Metadata::new([6; 16], 1),
    )
    .unwrap();
    let (entered, waiting) = mpsc::sync_channel(1);
    let (release, held) = mpsc::sync_channel::<()>(1);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let delivered = seen.clone();
    let _observation = store
        .observe_event_batches(
            move |batch| {
                if batch[0].seq == 0 {
                    entered.send(()).unwrap();
                    held.recv_timeout(Duration::from_secs(10)).unwrap();
                }
                delivered
                    .lock()
                    .unwrap()
                    .extend(batch.iter().map(|event| event.seq));
                true
            },
            || panic!("unexpected gap"),
        )
        .unwrap();
    store
        .submit(|tx| session::append(tx, &event("zero"), None))
        .unwrap()
        .wait()
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    for index in 1..=600 {
        store
            .submit(move |tx| session::append(tx, &event(&format!("evt_{index}")), None))
            .unwrap()
            .wait()
            .unwrap();
    }
    release.send(()).unwrap();
    assert!(store.drain_observers(Duration::from_secs(5)));
    assert_eq!(*seen.lock().unwrap(), (0..=600).collect::<Vec<_>>());
    store.shutdown().unwrap();
}

#[test]
fn stalled_observer_does_not_own_store_shutdown() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        ycoding_store::Metadata::new([5; 16], 1),
    )
    .unwrap();
    let (entered, waiting) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let _stalled = store.observe_events(move |_| {
        entered.send(()).unwrap();
        let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(5));
        false
    });
    store
        .submit(|tx| session::append(tx, &event("first"), None))
        .unwrap()
        .wait()
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    let start = std::time::Instant::now();
    store.shutdown().unwrap();
    drop(release);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "observer still owns shutdown"
    );
}

#[test]
fn observer_reuse_across_sequential_registration_churn() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        ycoding_store::Metadata::new([1; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let mut threads = std::collections::HashSet::new();
    for n in 0..32 {
        let (tx, rx) = mpsc::channel();
        let lease = client
            .observe_event_batches(
                move |events| {
                    tx.send((std::thread::current().id(), events[0].seq))
                        .unwrap();
                    true
                },
                || panic!("unexpected gap"),
            )
            .unwrap();
        client
            .submit(move |tx| session::append(tx, &event(&format!("churn-{n}")), None))
            .unwrap()
            .wait()
            .unwrap();
        let (worker, seq) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(seq, n);
        threads.insert(worker);
        assert!(client.drain_observers(Duration::from_secs(2)));
        drop(lease);
    }
    assert!(
        threads.len() <= 2,
        "sequential work used {} threads",
        threads.len()
    );
}

#[test]
fn zero_commit_observer_churn_does_not_leak_registrations() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        ycoding_store::Metadata::new([9; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let observed = Arc::new(AtomicUsize::new(0));
    for _ in 0..1000 {
        let count = observed.clone();
        let ev = client.observe_events(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            true
        });
        let count = observed.clone();
        let proj = client.observe_projections(move |_, _, _, _| {
            count.fetch_add(1, Ordering::Relaxed);
            true
        });
        let count = observed.clone();
        let shut = client.observe_shutdown(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        drop(ev);
        drop(proj);
        drop(shut);
    }
    client
        .submit(|tx| session::append(tx, &event("after-churn"), None))
        .unwrap()
        .wait()
        .unwrap();
    assert!(client.drain_observers(Duration::from_secs(2)));
    store.shutdown().unwrap();
    assert_eq!(
        observed.load(Ordering::Relaxed),
        0,
        "dropped observers must be removed immediately even without intervening commits"
    );
}
