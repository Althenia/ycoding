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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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
fn oversized_nested_answer_overflows_only_matching_subscribers() {
    let (_store, feed) = feed(8, 8);
    let owner = session::Id::new("ses_owner").unwrap();
    let (strict, _) = feed
        .subscribe_with_watermark(Scope::Session(owner.clone()), None, || {})
        .unwrap();
    let sibling = feed
        .subscribe(
            Scope::Session(session::Id::new("ses_other").unwrap()),
            None,
            || {},
        )
        .unwrap();
    let mut answer = String::with_capacity(MAX_SUBSCRIBER_BYTES + 1);
    answer.push('x');
    feed.emit(
        Data::QuestionReplied(Box::new(question::RepliedData {
            session_id: owner,
            request_id: request(1),
            answers: vec![vec![answer.into()]],
        })),
        None,
    )
    .unwrap();
    assert!(
        strict.next().is_err(),
        "one answer retains more than the entire subscriber budget"
    );
    assert_eq!(feed.subscribers(), 1);
    assert_eq!(feed.watermark(), 1);
    assert!(matches!(
        feed.subscribe(Scope::Global, Some(0), || {}),
        Err(ResumeError::Gap { oldest: 2 })
    ));
    feed.publish(event("evt_other", Some("ses_other"), "question.replied"));
    assert_eq!(positions(&sibling), [2]);
}

fn resident_usage(feed: &Feed) -> (usize, usize) {
    let state = lock(&feed.0.state);
    lock(&state.budget).usage()
}

#[test]
fn live_and_replay_share_a_reservation_until_the_last_buffer_releases_it() {
    let (_store, feed) = feed(1, 4);
    let global = feed.subscribe(Scope::Global, None, || {}).unwrap();
    let owner = Scope::Session(session::Id::new("ses_synthetic").unwrap());
    let live = feed.subscribe(owner.clone(), None, || {}).unwrap();
    replied(&feed, 1);
    let original = resident_usage(&feed);
    assert_eq!(original.1, 1);
    assert_eq!(lock(&global.queue.state).queued_bytes, original.0);
    assert_eq!(lock(&live.queue.state).queued_bytes, original.0);
    let replay = feed.subscribe(owner, Some(0), || {}).unwrap();
    assert_eq!(resident_usage(&feed), original);
    assert!(Arc::ptr_eq(
        &global.next().unwrap().unwrap(),
        &live.next().unwrap().unwrap(),
    ));
    feed.publish(event("evt_other", None, "config.updated"));
    let ring_bytes = lock(&feed.0.state).ring_bytes;
    assert_eq!(resident_usage(&feed), (original.0 + ring_bytes, 1));
    drop(replay);
    assert_eq!(resident_usage(&feed), (ring_bytes, 0));
}

fn large_event(data: Data, index: usize) -> Ephemeral {
    let mut id = String::with_capacity(22 * 1024 * 1024);
    id.push_str(&format!("evt_{index}"));
    Ephemeral {
        id: id.into(),
        created: 1,
        session: data.session().unwrap(),
        location: None,
        metadata: None,
        data,
    }
}

#[test]
fn session_limit_spans_disjoint_global_filters_and_recovers_after_drop() {
    let (_store, feed) = feed(1, 8);
    let owner = session::Id::new("ses_owner").unwrap();
    let first = feed
        .subscribe_types(Scope::Global, &["question.replied"], || {})
        .unwrap();
    let second = feed
        .subscribe_types(Scope::Global, &["question.rejected"], || {})
        .unwrap();
    let third = feed
        .subscribe_types(Scope::Global, &["session.idle"], || {})
        .unwrap();
    let sibling = feed
        .subscribe(
            Scope::Session(session::Id::new("ses_sibling").unwrap()),
            None,
            || {},
        )
        .unwrap();
    feed.publish(large_event(
        Data::QuestionReplied(Box::new(question::RepliedData {
            session_id: owner.clone(),
            request_id: request(1),
            answers: vec![],
        })),
        1,
    ));
    feed.publish(large_event(
        Data::QuestionRejected(Box::new(question::RejectedData {
            session_id: owner.clone(),
            request_id: request(2),
        })),
        2,
    ));
    let idle = Data::SessionIdle(Box::new(ycoding_schema::session_status_event::IdleData {
        session_id: owner,
    }));
    feed.publish(large_event(idle.clone(), 3));
    assert!(third.next().is_err());
    assert_eq!(resident_usage(&feed).1, 1);
    assert!(resident_usage(&feed).0 <= 64 * 1024 * 1024);
    assert!(matches!(
        feed.subscribe(Scope::Global, Some(2), || {}),
        Err(ResumeError::Gap { oldest: 4 })
    ));
    drop(first);
    let recovered = feed
        .subscribe_types(Scope::Global, &["session.idle"], || {})
        .unwrap();
    feed.publish(large_event(idle, 4));
    assert_eq!(positions(&recovered), [4]);
    assert_eq!(positions(&second), [2]);
    feed.publish(event(
        "evt_sibling",
        Some("ses_sibling"),
        "question.replied",
    ));
    assert_eq!(positions(&sibling), [5]);
}

#[test]
fn feed_limit_includes_sessionless_payloads_and_releases_on_dequeue() {
    let (_store, feed) = feed(0, 8);
    let mut subscribers = Vec::new();
    for index in 0..5 {
        let session_id = session::Id::new(format!("ses_owner_{index}")).unwrap();
        subscribers.push(
            feed.subscribe(Scope::Session(session_id.clone()), None, || {})
                .unwrap(),
        );
        feed.publish(large_event(
            Data::SessionIdle(Box::new(ycoding_schema::session_status_event::IdleData {
                session_id,
            })),
            index,
        ));
    }
    let global = feed
        .subscribe_types(Scope::Global, &["config.updated"], || {})
        .unwrap();
    let config = Data::ConfigUpdated(Box::new(ycoding_schema::config::Empty));
    feed.publish(large_event(config.clone(), 5));
    assert!(global.next().is_err());
    assert_eq!(resident_usage(&feed).1, 5);
    assert!(resident_usage(&feed).0 <= 128 * 1024 * 1024);
    assert_eq!(positions(&subscribers[0]), [1]);
    let recovered = feed
        .subscribe_types(Scope::Global, &["config.updated"], || {})
        .unwrap();
    feed.publish(large_event(config, 6));
    assert_eq!(positions(&recovered), [7]);
    drop(subscribers);
    assert_eq!(resident_usage(&feed), (0, 0));
}

#[test]
fn registry_refuses_excess_admission_without_displacing_existing_routes() {
    let (_store, feed) = feed(0, 1);
    assert!(matches!(
        feed.subscribe_types(Scope::Global, &[&"x".repeat(MAX_FILTER_BYTES + 1)], || {}),
        Err(ResumeError::Capacity)
    ));
    let mut subscribers: Vec<_> = (0..MAX_SUBSCRIBERS)
        .map(|_| feed.subscribe(Scope::Global, None, || {}).unwrap())
        .collect();
    assert!(matches!(
        feed.subscribe(Scope::Global, None, || {}),
        Err(ResumeError::Capacity)
    ));
    subscribers.pop();
    let replacement = feed.subscribe(Scope::Global, None, || {}).unwrap();
    replied(&feed, 1);
    assert_eq!(positions(&subscribers[0]), [1]);
    assert_eq!(positions(&replacement), [1]);
    drop(subscribers);
    assert_eq!(resident_usage(&feed), (0, 0));
}

#[test]
fn durable_weight_includes_json_slots_and_lossless_backing_storage() {
    let mut units = Vec::with_capacity(4096);
    units.push(0xd800);
    let mut values = Vec::with_capacity(256);
    let minimum = units.capacity() * size_of::<u16>() + values.capacity() * size_of::<JsonValue>();
    values.push(JsonValue::String(LosslessString::from_utf16(units)));
    let item = Item {
        position: 1,
        payload: Payload::Durable(Event {
            id: "evt_nested".into(),
            aggregate_id: "ses_nested".into(),
            type_: "session.tool.success.1".into(),
            seq: 1,
            created: 1,
            data: JsonValue::Array(values),
        }),
    };
    assert!(estimate_item_bytes(&item) >= size_of::<Item>() + minimum);
}

#[test]
fn empty_data_still_charges_location_session_and_metadata_capacity() {
    let mut publication = event("evt_envelope", Some("ses_owner"), "config.updated");
    let directory = format!("/{}", "a".repeat(4096));
    let mut metadata = JsonObject::new();
    let slots = Vec::<JsonValue>::with_capacity(512);
    let minimum = directory.len() + slots.capacity() * size_of::<JsonValue>();
    metadata.insert("nested".into(), JsonValue::Array(slots));
    publication.location = Some(location::Ref {
        directory: ycoding_schema::schema::AbsolutePath::new(directory).unwrap(),
        workspace_id: None,
    });
    publication.metadata = Some(metadata);
    let item = Item {
        position: 1,
        payload: Payload::Ephemeral(publication),
    };
    assert!(estimate_item_bytes(&item) >= size_of::<Item>() + minimum);
}

#[test]
fn oversized_tool_content_slots_are_shed_before_reliable_delivery() {
    let (_store, feed) = feed(8, 8);
    let (lossy, _) = feed
        .subscribe_with_watermark_lossy(Scope::Global, None, || {})
        .unwrap();
    let (strict, _) = feed
        .subscribe_with_watermark(Scope::Global, None, || {})
        .unwrap();
    feed.emit(
        Data::SessionToolProgress(Box::new(ephemeral::ToolProgress {
            session_id: session::Id::new("ses_synthetic").unwrap(),
            assistant_message_id: ycoding_schema::session_message::Id::new("msg_synthetic")
                .unwrap(),
            call_id: "call_synthetic".into(),
            structured: JsonObject::new(),
            content: Vec::with_capacity(
                MAX_SUBSCRIBER_BYTES / size_of::<ycoding_schema::llm::ToolContent>() + 1,
            ),
        })),
        None,
    )
    .unwrap();
    assert!(strict.next().is_err());
    assert!(lossy.next().unwrap().is_none());
    replied(&feed, 1);
    assert_eq!(positions(&lossy), [2]);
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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(subscriber.next().unwrap().unwrap().position, 1);
    feed.publish(event("evt_3", None, "config.updated"));
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(positions(&subscriber), [2, 3, 4]);
    feed.publish(event("evt_4", None, "config.updated"));
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    feed.publish(event("evt_2", None, "config.updated"));
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    feed.publish(event("evt_3", None, "config.updated"));
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(positions(&subscriber), [1, 2, 3]);
    feed.publish(event("evt_4", None, "config.updated"));
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
    assert_eq!(positions(&fast), [1]);
    feed.publish(event("evt_2", None, "config.updated"));
    assert_eq!(positions(&fast), [2]);
    feed.publish(event("evt_3", None, "config.updated"));
    assert_eq!(positions(&fast), [3]);
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));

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
        assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
        assert_eq!(positions(&failed), [index + 1]);
        assert_eq!(positions(&healthy), [index + 1]);
    }
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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
    assert!(feed.drain_notifications(std::time::Duration::from_secs(5)));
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

#[test]
fn internal_consumers_can_resubscribe_when_client_slots_fill_after_a_gap() {
    let (_store, feed) = feed(0, 1);
    let consumer = feed
        .subscribe_recovery(&["question.replied"], || {})
        .unwrap();
    feed.gap();
    assert!(consumer.next().is_err());
    let _clients: Vec<_> = (0..MAX_SUBSCRIBERS)
        .map(|_| feed.subscribe(Scope::Global, None, || {}).unwrap())
        .collect();
    let _locations: Vec<_> = (0..32)
        .map(|_| {
            feed.subscribe_consumer(&["integration.connection.updated"], || {})
                .unwrap()
        })
        .collect();
    assert!(matches!(
        feed.subscribe_consumer(&["integration.connection.updated"], || {}),
        Err(ResumeError::Capacity)
    ));
    let next = feed
        .subscribe_recovery(&["question.replied"], || {})
        .unwrap();
    let _other_owners: Vec<_> = (1..8)
        .map(|_| {
            feed.subscribe_recovery(&["session.task.updated.1"], || {})
                .unwrap()
        })
        .collect();
    assert!(matches!(
        feed.subscribe_recovery(&["question.replied"], || {}),
        Err(ResumeError::Capacity)
    ));
    replied(&feed, 1);
    assert_eq!(positions(&next), [2]);
}

#[test]
fn lossy_reordering_keeps_reliable_items_under_delta_pressure() {
    let (_store, feed) = feed(2, 1);
    let subscriber = feed.subscribe(Scope::Global, None, || {}).unwrap();
    let budget = lock(&feed.0.state).budget.clone();
    let make = |position, streaming| {
        Resident::new(
            Item {
                position,
                payload: Payload::Ephemeral(event("evt", None, "config.updated")),
            },
            64,
            streaming,
            &budget,
        )
    };
    let mut backlog = lock(&subscriber.queue.state);
    for ticket in 1..5000 {
        backlog.deliver(&subscriber.queue, ticket, &make(ticket + 1, true));
    }
    backlog.deliver(&subscriber.queue, 0, &make(1, false));
    drop(backlog);
    assert_eq!(positions(&subscriber), [1]);
    lock(&subscriber.queue.state).deliver(&subscriber.queue, 5000, &make(5001, false));
    assert_eq!(positions(&subscriber), [5001]);
}

#[test]
fn usage_recovery_advances_while_fresh_work_remains_queued() {
    let mut state = UsageState {
        overflow_rescan: true,
        ..Default::default()
    };
    for n in 0..10 {
        state
            .queue
            .push_back(session::Id::new(format!("ses_{n}")).unwrap());
    }
    let first = state.next_work();
    let second = state.next_work();
    assert!(matches!(
        (first, second),
        (Some(UsageWork::Session(_)), Some(UsageWork::Rescan))
            | (Some(UsageWork::Rescan), Some(UsageWork::Session(_)))
    ));
}

#[test]
fn saturated_wakes_leave_an_independent_waiter_and_shutdown_runnable() {
    use std::sync::mpsc;
    let (_store, feed) = feed(4, 4);
    let (entered, started) = mpsc::channel();
    let mut held = Vec::new();
    for _ in 0..2 {
        let (release, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let entered = entered.clone();
        held.push((
            release,
            feed.subscribe_types(Scope::Global, &["question.replied"], move || {
                entered.send(()).unwrap();
                let _ = lock(&wait).recv_timeout(Duration::from_secs(5));
            })
            .unwrap(),
        ));
    }
    replied(&feed, 1);
    for _ in 0..2 {
        started.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    let (wake, ready) = mpsc::channel();
    let _healthy = feed
        .subscribe(Scope::Global, None, move || {
            let _ = wake.send(());
        })
        .unwrap();
    rejected(&feed, 2);
    let progress = ready.recv_timeout(Duration::from_secs(1));
    let (done, finished) = mpsc::channel();
    let worker = thread::spawn(move || {
        drop(feed);
        let _ = done.send(());
    });
    let stopped = finished.recv_timeout(Duration::from_secs(1));
    drop(held);
    worker.join().unwrap();
    assert!(
        progress.is_ok() && stopped.is_ok(),
        "healthy={progress:?} shutdown={stopped:?}"
    );
}
