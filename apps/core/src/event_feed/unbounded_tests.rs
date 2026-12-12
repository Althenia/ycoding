use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use ycoding_schema::{DomainDecode, JsonValue, question};

fn feed(retained: usize, capacity: usize) -> (ycoding_store::Store, Feed) {
    let store = ycoding_store::Store::disposable(
        ycoding_store::Options::core(),
        ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
        ycoding_store::Metadata::new([19; 16], 1),
    )
    .unwrap();
    let feed = Feed::attach_with(&store.client(), retained, capacity);
    (store, feed)
}

fn request(index: usize) -> question::Id {
    question::Id::decode(&JsonValue::String(format!("que_{index}").into())).unwrap()
}

fn replied(feed: &Feed, index: usize) {
    feed.emit(
        Data::QuestionReplied(Box::new(question::RepliedData {
            session_id: session::Id::new("ses_synthetic").unwrap(),
            request_id: request(index),
            answers: vec![],
        })),
        None,
    )
    .unwrap();
}

fn rejected(feed: &Feed, index: usize) {
    feed.emit(
        Data::QuestionRejected(Box::new(question::RejectedData {
            session_id: session::Id::new("ses_synthetic").unwrap(),
            request_id: request(index),
        })),
        None,
    )
    .unwrap();
}

fn drained(subscriber: &Subscriber) -> Vec<question::Id> {
    let mut found = Vec::new();
    while let Some(item) = subscriber
        .next()
        .expect("an unbounded subscriber never overflows")
    {
        let Payload::Ephemeral(event) = &item.payload else {
            panic!("only ephemeral replies are subscribed");
        };
        let Data::QuestionReplied(data) = &event.data else {
            panic!("only the subscribed type is queued");
        };
        found.push(data.request_id.clone());
    }
    found
}

#[test]
fn an_unbounded_subscription_delivers_every_matching_item_in_order_past_the_default_capacity() {
    let (_store, feed) = feed(RETAINED_ITEMS, SUBSCRIBER_CAPACITY);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = wakes.clone();
    let subscriber = feed
        .subscribe_types_unbounded(Scope::Global, &["question.replied"], move || {
            counted.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
    let total = SUBSCRIBER_CAPACITY + 904;
    for index in 0..total {
        rejected(&feed, index);
        replied(&feed, index);
    }
    assert!(wakes.load(Ordering::SeqCst) >= 1);
    assert_eq!(
        drained(&subscriber),
        (0..total).map(request).collect::<Vec<_>>()
    );
    assert!(subscriber.next().unwrap().is_none());
    assert_eq!(feed.subscribers(), 1);
}

#[test]
fn a_bounded_subscription_still_reports_overflow_and_leaves_the_feed() {
    let (_store, feed) = feed(16, 2);
    let bounded = feed
        .subscribe_types(Scope::Global, &["question.replied"], || {})
        .unwrap();
    let unbounded = feed
        .subscribe_types_unbounded(Scope::Global, &["question.replied"], || {})
        .unwrap();
    for index in 0..3 {
        replied(&feed, index);
    }
    assert_eq!(bounded.next().unwrap_err(), Overflow { capacity: 2 });
    assert_eq!(feed.subscribers(), 1);
    assert_eq!(drained(&unbounded), (0..3).map(request).collect::<Vec<_>>());
}

#[test]
fn streaming_flood_preserves_execution_event_and_subscriber() {
    let (store, feed) = feed(16, 2);
    let subscriber = feed.subscribe(Scope::Global, None, || {}).unwrap();
    let session = session::Id::new("ses_flood").unwrap();
    let message = ycoding_schema::session_message::Id::new("msg_flood").unwrap();
    for _ in 0..4 {
        feed.publish(Ephemeral {
            id: "evt_delta".into(),
            created: 0,
            session: Some(session.clone()),
            location: None,
            metadata: None,
            data: Data::SessionTextDelta(Box::new(ephemeral::Fragment {
                session_id: session.clone(),
                assistant_message_id: message.clone(),
                ordinal: ycoding_schema::schema::NonNegativeInt::new(0).unwrap(),
                delta: "x".into(),
            })),
        });
    }
    store
        .client()
        .submit(|tx| {
            ycoding_store::session::append(
                tx,
                &ycoding_store::session::NewEvent {
                    id: "evt_execution".into(),
                    aggregate_id: "ses_flood".into(),
                    created: 0,
                    type_: "session.execution.started.1".into(),
                    data: ycoding_schema::parse_json("{}").unwrap(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let mut delivered = false;
    while let Some(item) = subscriber.next().unwrap() {
        delivered |= matches!(&item.payload, Payload::Durable(event) if event.type_.as_str() == Some("session.execution.started.1"));
    }
    assert!(delivered);
    assert_eq!(feed.subscribers(), 1);
}

#[test]
fn the_retained_ring_still_reports_a_gap_for_a_resume_it_no_longer_holds() {
    let (_store, feed) = feed(2, 8);
    for index in 0..5 {
        replied(&feed, index);
    }
    assert!(matches!(
        feed.subscribe(Scope::Global, Some(0), || {}),
        Err(ResumeError::Gap { oldest: 4 })
    ));
    assert!(matches!(
        feed.subscribe(Scope::Global, Some(9), || {}),
        Err(ResumeError::Ahead { latest: 5 })
    ));
}

#[test]
fn dropping_an_unbounded_subscriber_unsubscribes_it() {
    let (_store, feed) = feed(16, 2);
    let subscriber = feed
        .subscribe_types_unbounded(Scope::Global, &["question.replied"], || {})
        .unwrap();
    assert_eq!(feed.subscribers(), 1);
    drop(subscriber);
    assert_eq!(feed.subscribers(), 0);
}

fn event(id: &str, session: Option<&str>, kind: &str) -> Ephemeral {
    let session = session.map(|id| session::Id::new(id).unwrap());
    let data = match kind {
        "config.updated" => Data::ConfigUpdated(Box::new(ycoding_schema::config::Empty)),
        "question.replied" => Data::QuestionReplied(Box::new(question::RepliedData {
            session_id: session.clone().unwrap(),
            request_id: request(1),
            answers: vec![],
        })),
        _ => panic!("unexpected fixture type"),
    };
    Ephemeral {
        id: id.into(),
        created: 0,
        session,
        location: None,
        metadata: None,
        data,
    }
}

fn positions(subscriber: &Subscriber) -> Vec<u64> {
    std::iter::from_fn(|| subscriber.next().unwrap())
        .map(|item| item.position)
        .collect()
}

#[test]
fn wake_is_coalesced_until_the_queue_is_drained_then_rearmed() {
    let (_store, feed) = feed(16, 8);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let subscriber = feed
        .subscribe(Scope::Global, None, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();

    for index in 0..3 {
        feed.publish(event(&format!("evt_{index}"), None, "config.updated"));
    }
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(subscriber.next().unwrap().unwrap().position, 1);
    feed.publish(event("evt_3", None, "config.updated"));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(positions(&subscriber), [2, 3, 4]);
    feed.publish(event("evt_4", None, "config.updated"));
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert_eq!(positions(&subscriber), [5]);
}

#[test]
fn live_event_wakes_a_subscriber_with_undrained_replay() {
    let (_store, feed) = feed(16, 8);
    feed.publish(event("evt_1", None, "config.updated"));
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let subscriber = feed
        .subscribe(Scope::Global, Some(0), move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    feed.publish(event("evt_2", None, "config.updated"));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    feed.publish(event("evt_3", None, "config.updated"));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(positions(&subscriber), [1, 2, 3]);
    feed.publish(event("evt_4", None, "config.updated"));
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert_eq!(positions(&subscriber), [4]);
}

#[test]
fn a_durable_commit_batch_wakes_once_and_preserves_append_order() {
    let (store, feed) = feed(16, 8);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let subscriber = feed
        .subscribe(Scope::Global, None, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
    store
        .client()
        .submit(|tx| {
            for index in 0..3 {
                ycoding_store::session::append(
                    tx,
                    &ycoding_store::session::NewEvent {
                        id: format!("evt_{index}").into(),
                        aggregate_id: "ses_one".into(),
                        created: 0,
                        type_: "session.pinned.1".into(),
                        data: ycoding_schema::parse_json("{}").unwrap(),
                    },
                    None,
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(positions(&subscriber), [1, 2, 3]);
}

#[test]
fn overflow_notifies_a_nonempty_queue_and_removes_only_the_slow_subscriber() {
    let (_store, feed) = feed(16, 2);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let slow = feed
        .subscribe(Scope::Global, None, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
    let fast = feed.subscribe(Scope::Global, None, || {}).unwrap();

    feed.publish(event("evt_1", None, "config.updated"));
    assert_eq!(positions(&fast), [1]);
    feed.publish(event("evt_2", None, "config.updated"));
    assert_eq!(positions(&fast), [2]);
    feed.publish(event("evt_3", None, "config.updated"));
    assert_eq!(positions(&fast), [3]);
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert_eq!(slow.next().unwrap_err(), Overflow { capacity: 2 });
    assert_eq!(feed.subscribers(), 1);
    drop(slow);
    assert_eq!(feed.subscribers(), 1);
}

#[test]
fn scope_and_type_filters_route_once_and_share_each_payload() {
    let (store, feed) = feed(16, 16);
    let one = session::Id::new("ses_one").unwrap();
    let two = session::Id::new("ses_two").unwrap();
    let all = feed.subscribe(Scope::Global, None, || {}).unwrap();
    let only_one = feed
        .subscribe(Scope::Session(one.clone()), None, || {})
        .unwrap();
    let typed = feed
        .subscribe_types(
            Scope::Session(one.clone()),
            &["question.replied", "question.replied", "session.pinned.1"],
            || {},
        )
        .unwrap();
    let other = feed
        .subscribe_types(Scope::Session(two), &["question.replied"], || {})
        .unwrap();
    let none = feed.subscribe_types(Scope::Global, &[], || {}).unwrap();

    feed.publish(event("evt_1", Some("ses_one"), "question.replied"));
    feed.publish(event("evt_2", Some("ses_two"), "question.replied"));
    feed.publish(event("evt_3", None, "config.updated"));
    store
        .client()
        .submit(|tx| {
            for (id, session) in [("evt_4", "ses_one"), ("evt_5", "ses_two")] {
                ycoding_store::session::append(
                    tx,
                    &ycoding_store::session::NewEvent {
                        id: id.into(),
                        aggregate_id: session.into(),
                        created: 0,
                        type_: "session.pinned.1".into(),
                        data: ycoding_schema::parse_json("{}").unwrap(),
                    },
                    None,
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();

    let global_first = all.next().unwrap().unwrap();
    let scoped_first = only_one.next().unwrap().unwrap();
    let typed_first = typed.next().unwrap().unwrap();
    assert!(Arc::ptr_eq(&global_first, &scoped_first));
    assert!(Arc::ptr_eq(&global_first, &typed_first));
    assert_eq!(positions(&all), [2, 3, 4, 5]);
    assert_eq!(positions(&only_one), [4]);
    assert_eq!(positions(&typed), [4]);
    assert_eq!(positions(&other), [2]);
    assert!(positions(&none).is_empty());
    drop(typed);
    feed.publish(event("evt_6", Some("ses_one"), "question.replied"));
    assert_eq!(positions(&all), [6]);
    assert_eq!(positions(&only_one), [6]);
    assert!(positions(&other).is_empty());
}

#[test]
fn wake_rearms_when_an_item_is_drained_before_the_prior_callback_returns() {
    use std::{sync::mpsc, thread, time::Duration};
    let (_store, feed) = feed(16, 8);
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let (entered, received) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let subscriber = feed
        .subscribe(Scope::Global, None, move || {
            let call = counter.fetch_add(1, Ordering::SeqCst);
            entered.send(call).unwrap();
            if call == 0 {
                lock(&released).recv().unwrap();
            }
        })
        .unwrap();
    let publisher = {
        let feed = feed.clone();
        thread::spawn(move || feed.publish(event("evt_1", None, "config.updated")))
    };
    assert_eq!(received.recv_timeout(Duration::from_secs(10)).unwrap(), 0);
    assert_eq!(positions(&subscriber), [1]);
    feed.publish(event("evt_2", None, "config.updated"));
    assert_eq!(received.recv_timeout(Duration::from_secs(10)).unwrap(), 1);
    assert_eq!(positions(&subscriber), [2]);
    release.send(()).unwrap();
    publisher.join().unwrap();
}

#[test]
fn replay_and_live_items_stay_ordered_and_shared_with_zero_retention_gap() {
    let (_store, feed) = feed(2, 4);
    feed.publish(event("evt_1", Some("ses_one"), "question.replied"));
    feed.publish(event("evt_2", None, "config.updated"));
    feed.publish(event("evt_3", Some("ses_one"), "question.replied"));
    assert!(matches!(
        feed.subscribe(Scope::Global, Some(0), || {}),
        Err(ResumeError::Gap { oldest: 2 })
    ));
    let replay = feed
        .subscribe(
            Scope::Session(session::Id::new("ses_one").unwrap()),
            Some(1),
            || {},
        )
        .unwrap();
    let global = feed.subscribe(Scope::Global, Some(1), || {}).unwrap();
    assert_eq!(global.next().unwrap().unwrap().position, 2);
    assert!(Arc::ptr_eq(
        &replay.next().unwrap().unwrap(),
        &global.next().unwrap().unwrap()
    ));
    feed.publish(event("evt_4", Some("ses_one"), "question.replied"));
    assert_eq!(positions(&replay), [4]);
    assert_eq!(positions(&global), [4]);

    let (_store, empty) = self::feed(0, 0);
    empty.publish(event("evt_1", None, "config.updated"));
    assert!(matches!(
        empty.subscribe(Scope::Global, Some(0), || {}),
        Err(ResumeError::Gap { oldest: 2 })
    ));
    let overflow = empty.subscribe(Scope::Global, Some(1), || {}).unwrap();
    empty.publish(event("evt_2", None, "config.updated"));
    assert_eq!(overflow.next().unwrap_err(), Overflow { capacity: 0 });
}

#[test]
fn a_panicking_wake_does_not_disconnect_durable_events_or_other_subscribers() {
    let (store, feed) = feed(16, 8);
    let failed = feed
        .subscribe(Scope::Global, None, || panic!("synthetic wake failure"))
        .unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let healthy = feed
        .subscribe(Scope::Global, None, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
    for index in 0..2 {
        store
            .client()
            .submit(move |tx| {
                ycoding_store::session::append(
                    tx,
                    &ycoding_store::session::NewEvent {
                        id: format!("evt_{index}").into(),
                        aggregate_id: "ses_one".into(),
                        created: 0,
                        type_: "session.pinned.1".into(),
                        data: ycoding_schema::parse_json("{}").unwrap(),
                    },
                    None,
                )?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(positions(&failed), [index + 1]);
        assert_eq!(positions(&healthy), [index + 1]);
    }
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert_eq!(feed.watermark(), 2);
}

#[test]
fn a_later_event_retries_a_failed_wake_without_losing_queued_items() {
    let (_store, feed) = feed(16, 8);
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = attempts.clone();
    let subscriber = feed
        .subscribe(Scope::Global, None, move || {
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("synthetic wake failure");
            }
        })
        .unwrap();
    feed.publish(event("evt_1", None, "config.updated"));
    feed.publish(event("evt_2", None, "config.updated"));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(positions(&subscriber), [1, 2]);
    assert_eq!(feed.subscribers(), 1);
}

#[test]
fn a_failed_wake_retries_when_an_event_arrives_during_the_callback() {
    use std::{sync::mpsc, thread, time::Duration};
    let (_store, feed) = feed(16, 8);
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = attempts.clone();
    let (entered, received) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let subscriber = feed
        .subscribe(Scope::Global, None, move || {
            let attempt = counted.fetch_add(1, Ordering::SeqCst);
            entered.send(attempt).unwrap();
            if attempt == 0 {
                lock(&released).recv().unwrap();
                panic!("synthetic wake failure");
            }
        })
        .unwrap();
    let publisher = {
        let feed = feed.clone();
        thread::spawn(move || feed.publish(event("evt_1", None, "config.updated")))
    };
    assert_eq!(received.recv_timeout(Duration::from_secs(10)).unwrap(), 0);
    feed.publish(event("evt_2", None, "config.updated"));
    assert!(received.try_recv().is_err());
    release.send(()).unwrap();
    publisher.join().unwrap();
    assert_eq!(received.recv_timeout(Duration::from_secs(10)).unwrap(), 1);
    assert_eq!(positions(&subscriber), [1, 2]);
}

#[test]
fn repeated_wake_panics_cannot_retry_indefinitely_during_publication() {
    let (_store, feed) = feed(16, 8);
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = attempts.clone();
    let nested = Arc::downgrade(&feed.0);
    let subscriber = feed
        .subscribe(Scope::Global, None, move || {
            let attempt = counted.fetch_add(1, Ordering::SeqCst);
            if attempt < 3 {
                Feed(nested.upgrade().unwrap()).publish(event(
                    "evt_nested",
                    None,
                    "config.updated",
                ));
            }
            panic!("synthetic persistent wake failure");
        })
        .unwrap();
    feed.publish(event("evt_1", None, "config.updated"));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(positions(&subscriber), [1, 2, 3]);
    assert_eq!(feed.subscribers(), 1);
}

#[test]
fn an_old_failed_callback_cannot_rearm_a_newer_successful_wake() {
    use std::{sync::mpsc, thread, time::Duration};
    let (_store, feed) = feed(16, 8);
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = attempts.clone();
    let (entered, received) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let subscriber = feed
        .subscribe(Scope::Global, None, move || {
            let attempt = counted.fetch_add(1, Ordering::SeqCst);
            entered.send(attempt).unwrap();
            if attempt == 0 {
                lock(&released).recv().unwrap();
                panic!("synthetic wake failure");
            }
        })
        .unwrap();
    let publisher = {
        let feed = feed.clone();
        thread::spawn(move || feed.publish(event("evt_1", None, "config.updated")))
    };
    assert_eq!(received.recv_timeout(Duration::from_secs(10)).unwrap(), 0);
    assert_eq!(positions(&subscriber), [1]);
    feed.publish(event("evt_2", None, "config.updated"));
    assert_eq!(received.recv_timeout(Duration::from_secs(10)).unwrap(), 1);
    release.send(()).unwrap();
    publisher.join().unwrap();
    feed.publish(event("evt_3", None, "config.updated"));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(positions(&subscriber), [2, 3]);
}

#[test]
fn lossless_durable_ids_route_without_treating_invalid_utf16_as_a_type_name() {
    let (store, feed) = feed(16, 8);
    let aggregate = LosslessString::from_utf16(vec![115, 101, 115, 95, 0xd800]);
    let unknown_type = LosslessString::from_utf16(vec![0xd800]);
    let scope = Scope::Session(session::Id::new(aggregate.clone()).unwrap());
    let all = feed.subscribe(Scope::Global, None, || {}).unwrap();
    let scoped = feed.subscribe(scope.clone(), None, || {}).unwrap();
    let typed = feed
        .subscribe_types(scope, &["session.pinned.1"], || {})
        .unwrap();
    store
        .client()
        .submit(move |tx| {
            for (id, type_) in [
                ("evt_1", LosslessString::from("session.pinned.1")),
                ("evt_2", unknown_type),
            ] {
                ycoding_store::session::append(
                    tx,
                    &ycoding_store::session::NewEvent {
                        id: id.into(),
                        aggregate_id: aggregate.clone(),
                        created: 0,
                        type_,
                        data: ycoding_schema::parse_json("{}").unwrap(),
                    },
                    None,
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(positions(&all), [1, 2]);
    assert_eq!(positions(&scoped), [1, 2]);
    assert_eq!(positions(&typed), [1]);
}

#[test]
fn concurrent_publish_and_replay_handoff_has_one_shared_total_order() {
    use std::{sync::Barrier, thread};
    let (_store, feed) = feed(256, 256);
    let live = feed.subscribe(Scope::Global, None, || {}).unwrap();
    let barrier = Arc::new(Barrier::new(3));
    let workers = (0..2)
        .map(|worker| {
            let feed = feed.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                for index in 0..100 {
                    feed.publish(event(
                        &format!("evt_{worker}_{index}"),
                        None,
                        "config.updated",
                    ));
                }
            })
        })
        .collect::<Vec<_>>();
    barrier.wait();
    let replay = feed.subscribe(Scope::Global, Some(0), || {}).unwrap();
    for worker in workers {
        worker.join().unwrap();
    }
    for expected in 1..=200 {
        let live_item = live.next().unwrap().unwrap();
        let replay_item = replay.next().unwrap().unwrap();
        assert_eq!(live_item.position, expected);
        assert!(Arc::ptr_eq(&live_item, &replay_item));
    }
    assert!(live.next().unwrap().is_none());
    assert!(replay.next().unwrap().is_none());
}
