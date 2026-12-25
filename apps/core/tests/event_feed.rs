use std::{
    ops::Bound,
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use ycoding_core::{
    event_feed::{Ephemeral, Feed, Item, Overflow, Payload, ResumeError, Scope, Subscriber},
    session::store::Service,
};
use ycoding_schema::{DomainDecode, LosslessString, parse_json, session};
use ycoding_store::{
    Client, Error, TableSpec, Write,
    session::{self as tables, NewEvent},
};

#[path = "autonomy_support/mod.rs"]
mod support;

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn pinned(session: &str, event: &str, kind: &str) -> NewEvent {
    NewEvent {
        id: event.into(),
        aggregate_id: session.into(),
        created: 5,
        type_: kind.into(),
        data: parse_json(&format!(r#"{{"sessionID":"{session}"}}"#)).unwrap(),
    }
}

fn remove_events(
    tx: &mut Write<'_>,
    owner: &LosslessString,
    removed: impl Fn(i64) -> bool,
) -> Result<(), Error> {
    for event in tx.scan::<tables::EventTable>(Bound::Unbounded, Bound::Unbounded, 1_000)? {
        if event.aggregate_id == *owner && removed(event.seq) {
            tx.delete::<tables::EventTable>(&tables::EventTable::primary_key(&event))?;
        }
    }
    Ok(())
}

fn ephemeral(event: &str, session: Option<&str>) -> Ephemeral {
    Ephemeral {
        id: event.into(),
        created: 7,
        session: session.map(id),
        metadata: None,
        location: None,
        data: ycoding_core::event_feed::Data::ConfigUpdated(Box::new(
            ycoding_schema::config::Empty,
        )),
    }
}

fn drain(subscriber: &Subscriber) -> Vec<Arc<Item>> {
    std::iter::from_fn(|| subscriber.next().unwrap()).collect()
}

fn positions(items: &[Arc<Item>]) -> Vec<u64> {
    items.iter().map(|item| item.position).collect()
}

fn durable(item: &Item) -> (String, i64, String) {
    let Payload::Durable(event) = &item.payload else {
        panic!("expected a durable event, got {item:?}");
    };
    (
        event.aggregate_id.to_utf8().unwrap(),
        event.seq,
        event.type_.to_utf8().unwrap(),
    )
}

fn ephemeral_id(item: &Item) -> String {
    let Payload::Ephemeral(event) = &item.payload else {
        panic!("expected an ephemeral event, got {item:?}");
    };
    event.id.to_utf8().unwrap()
}

fn live(feed: &Feed, scope: Scope) -> Subscriber {
    feed.subscribe(scope, None, || {}).unwrap()
}

fn append_in_one_transaction(client: &Client, events: Vec<NewEvent>) {
    client
        .submit(move |tx| {
            for event in &events {
                tables::append(tx, event, None)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(client.drain_observers(Duration::from_secs(5)));
}

#[test]
fn permission_cancellation_reaches_only_the_owning_session_feed() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    let owner = live(&feed, Scope::Session(id("ses_one")));
    let other = live(&feed, Scope::Session(id("ses_two")));
    let payload = parse_json(r#"{"sessionID":"ses_one","requestID":"per_cancelled"}"#).unwrap();
    let cancellation = ycoding_core::event_feed::Data::decode("permission.cancelled", &payload);
    assert!(cancellation.is_ok(), "{cancellation:?}");
    feed.emit(cancellation.unwrap(), None).unwrap();
    let items = drain(&owner);
    assert_eq!(items.len(), 1);
    let Payload::Ephemeral(event) = &items[0].payload else {
        panic!("expected a live cancellation");
    };
    assert_eq!(event.session.as_ref(), Some(&id("ses_one")));
    assert_eq!(event.data.name(), "permission.cancelled");
    assert!(drain(&other).is_empty());
}

#[test]
fn event_source_retains_one_feed_and_location_and_rejects_reassignment() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    let source = ycoding_core::event_feed::EventSource::default();
    let location = ycoding_schema::location::Ref::decode(
        &parse_json(r#"{"directory":"/project","workspaceID":"wrk_one"}"#).unwrap(),
    )
    .unwrap();
    let subscriber = live(&feed, Scope::Global);
    source.bind(feed.clone(), Some(location.clone())).unwrap();
    source.bind(feed.clone(), Some(location.clone())).unwrap();
    assert!(
        source
            .bind(
                Feed::attach_with(&store.client(), 16, 16),
                Some(location.clone())
            )
            .is_err()
    );
    assert!(source.bind(feed, None).is_err());
    source
        .emit(ycoding_core::event_feed::Data::ConfigUpdated(Box::new(
            ycoding_schema::config::Empty,
        )))
        .unwrap();
    let items = drain(&subscriber);
    assert_eq!(items.len(), 1);
    let Payload::Ephemeral(event) = &items[0].payload else {
        panic!("source emits an ephemeral");
    };
    assert_eq!(event.location, Some(location));
    assert!(event.session.is_none());
}

#[compio::test]
async fn committed_events_arrive_after_commit_in_commit_order_across_sessions() {
    let store = support::store();
    let sessions = Service::new(store.client());
    let feed = Feed::attach(&store.client());
    let subscriber = live(&feed, Scope::Global);

    for (session, event, kind) in [
        ("ses_one", "evt_a", "session.pinned.1"),
        ("ses_two", "evt_b", "session.pinned.1"),
        ("ses_one", "evt_c", "session.unpinned.1"),
    ] {
        sessions
            .publish(pinned(session, event, kind))
            .await
            .unwrap();
    }

    assert!(feed.drain_notifications(Duration::from_secs(5)));
    let items = drain(&subscriber);
    assert_eq!(positions(&items), [1, 2, 3]);
    assert_eq!(
        items.iter().map(|item| durable(item)).collect::<Vec<_>>(),
        [
            ("ses_one".into(), 0, "session.pinned.1".into()),
            ("ses_two".into(), 0, "session.pinned.1".into()),
            ("ses_one".into(), 1, "session.unpinned.1".into()),
        ]
    );
    assert_eq!(feed.watermark(), 3);
}

#[compio::test]
async fn an_event_is_visible_in_the_store_before_the_feed_announces_it() {
    let store = support::store();
    let sessions = Service::new(store.client());
    let feed = Feed::attach(&store.client());
    let seen = Arc::new(AtomicUsize::new(0));
    let watcher = {
        let (client, seen) = (store.client(), seen.clone());
        feed.subscribe(Scope::Global, None, move || {
            let page = Service::new(client.clone()).log(&id("ses_one"), None, 10);
            seen.store(page.unwrap().events.len(), Ordering::SeqCst);
        })
        .unwrap()
    };

    sessions
        .publish(pinned("ses_one", "evt_a", "session.pinned.1"))
        .await
        .unwrap();

    assert!(feed.drain_notifications(Duration::from_secs(5)));
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    assert_eq!(drain(&watcher).len(), 1);
}

#[test]
fn one_transaction_publishes_its_events_contiguously_in_append_order() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    let subscriber = live(&feed, Scope::Global);

    append_in_one_transaction(
        &store.client(),
        vec![
            pinned("ses_one", "evt_a", "session.pinned.1"),
            pinned("ses_two", "evt_b", "session.pinned.1"),
            pinned("ses_one", "evt_c", "session.unpinned.1"),
        ],
    );

    assert!(feed.drain_notifications(Duration::from_secs(5)));
    let items = drain(&subscriber);
    assert_eq!(positions(&items), [1, 2, 3]);
    assert_eq!(
        items.iter().map(|item| durable(item).1).collect::<Vec<_>>(),
        [0, 0, 1]
    );
}

#[test]
fn rolled_back_transactions_publish_nothing() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    let subscriber = live(&feed, Scope::Global);

    let failed = store
        .client()
        .submit(|tx| {
            tables::append(tx, &pinned("ses_one", "evt_a", "session.pinned.1"), None)?;
            Err::<(), _>(Error::Rejected("rolled back"))
        })
        .unwrap()
        .wait();
    assert!(failed.is_err());
    assert!(drain(&subscriber).is_empty());
    assert_eq!(feed.watermark(), 0);

    append_in_one_transaction(
        &store.client(),
        vec![pinned("ses_one", "evt_b", "session.pinned.1")],
    );
    assert!(feed.drain_notifications(Duration::from_secs(5)));
    let items = drain(&subscriber);
    assert_eq!(positions(&items), [1]);
    assert_eq!(durable(&items[0]).1, 0);
}

#[test]
fn session_scope_selects_that_sessions_durable_and_ephemeral_events_only() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    let one = live(&feed, Scope::Session(id("ses_one")));
    let global = live(&feed, Scope::Global);

    append_in_one_transaction(
        &store.client(),
        vec![
            pinned("ses_one", "evt_a", "session.pinned.1"),
            pinned("ses_two", "evt_b", "session.pinned.1"),
        ],
    );
    feed.publish(ephemeral("eph_one", Some("ses_one")));
    feed.publish(ephemeral("eph_two", Some("ses_two")));
    feed.publish(ephemeral("eph_none", None));

    let scoped = drain(&one);
    assert_eq!(positions(&scoped), [1, 3]);
    assert_eq!(durable(&scoped[0]).0, "ses_one");
    assert_eq!(ephemeral_id(&scoped[1]), "eph_one");
    assert_eq!(positions(&drain(&global)), [1, 2, 3, 4, 5]);
}

#[test]
fn durable_and_ephemeral_events_share_one_total_order() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    let subscriber = live(&feed, Scope::Global);

    append_in_one_transaction(
        &store.client(),
        vec![pinned("ses_one", "evt_a", "session.pinned.1")],
    );
    feed.publish(ephemeral("eph_a", Some("ses_one")));
    append_in_one_transaction(
        &store.client(),
        vec![pinned("ses_one", "evt_b", "session.unpinned.1")],
    );

    assert!(feed.drain_notifications(Duration::from_secs(5)));
    let items = drain(&subscriber);
    assert_eq!(positions(&items), [1, 2, 3]);
    assert!(matches!(items[0].payload, Payload::Durable(_)));
    assert_eq!(ephemeral_id(&items[1]), "eph_a");
    assert!(matches!(items[2].payload, Payload::Durable(_)));
}

#[test]
fn resume_from_a_watermark_replays_the_missed_events_and_continues_live() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    feed.publish(ephemeral("eph_1", None));
    feed.publish(ephemeral("eph_2", None));
    let watermark = feed.watermark();
    feed.publish(ephemeral("eph_3", None));
    feed.publish(ephemeral("eph_4", Some("ses_two")));

    let resumed = feed
        .subscribe(Scope::Global, Some(watermark), || {})
        .unwrap();
    feed.publish(ephemeral("eph_5", None));

    let items = drain(&resumed);
    assert_eq!(positions(&items), [3, 4, 5]);
    assert_eq!(
        items
            .iter()
            .map(|item| ephemeral_id(item))
            .collect::<Vec<_>>(),
        ["eph_3", "eph_4", "eph_5"]
    );
    assert!(drain(&resumed).is_empty());

    let at_head = feed
        .subscribe(Scope::Global, Some(feed.watermark()), || {})
        .unwrap();
    assert!(drain(&at_head).is_empty());
}

#[test]
fn resume_replay_respects_the_requested_scope() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    feed.publish(ephemeral("eph_1", Some("ses_one")));
    feed.publish(ephemeral("eph_2", Some("ses_two")));
    feed.publish(ephemeral("eph_3", Some("ses_one")));

    let resumed = feed
        .subscribe(Scope::Session(id("ses_one")), Some(0), || {})
        .unwrap();

    assert_eq!(positions(&drain(&resumed)), [1, 3]);
}

#[test]
fn resume_while_events_are_being_published_has_no_gap_and_no_duplicate() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    feed.publish(ephemeral("eph_0", None));
    let watermark = feed.watermark();
    let publisher = {
        let feed = feed.clone();
        thread::spawn(move || {
            for index in 0..500 {
                feed.publish(ephemeral(&format!("eph_{index}"), None));
            }
        })
    };

    let resumed = feed
        .subscribe(Scope::Global, Some(watermark), || {})
        .unwrap();
    publisher.join().unwrap();

    let received = positions(&drain(&resumed));
    assert_eq!(received, (watermark + 1..=501).collect::<Vec<_>>());
}

#[test]
fn live_subscription_watermark_partitions_concurrent_publication() {
    let store = support::store();
    let feed = Feed::attach_with(&store.client(), 512, 512);
    let barrier = Arc::new(Barrier::new(2));
    let publisher = {
        let feed = feed.clone();
        let barrier = barrier.clone();
        thread::spawn(move || {
            barrier.wait();
            for index in 0..256 {
                feed.publish(ephemeral(&format!("race_{index}"), None));
            }
        })
    };
    barrier.wait();
    let (subscriber, watermark) = feed
        .subscribe_with_watermark(Scope::Global, None, || {})
        .unwrap();
    publisher.join().unwrap();
    assert_eq!(
        positions(&drain(&subscriber)),
        (watermark + 1..=256).collect::<Vec<_>>()
    );
    let (replay, replay_watermark) = feed
        .subscribe_with_watermark(Scope::Global, Some(watermark), || {})
        .unwrap();
    assert_eq!(replay_watermark, 256);
    assert_eq!(
        positions(&drain(&replay)),
        (watermark + 1..=256).collect::<Vec<_>>()
    );
}

#[test]
fn replay_subscription_watermark_is_captured_before_live_delivery() {
    let store = support::store();
    let feed = Feed::attach_with(&store.client(), 4, 4);
    feed.publish(ephemeral("before_1", None));
    feed.publish(ephemeral("before_2", None));
    let (subscriber, watermark) = feed
        .subscribe_with_watermark(Scope::Global, Some(0), || {})
        .unwrap();
    feed.publish(ephemeral("after", None));
    assert_eq!(watermark, 2);
    assert_eq!(positions(&drain(&subscriber)), [1, 2, 3]);
}

#[test]
fn watermark_subscription_reports_replay_gaps_and_live_overflow() {
    let store = support::store();
    let feed = Feed::attach_with(&store.client(), 2, 2);
    for index in 0..3 {
        feed.publish(ephemeral(&format!("retained_{index}"), None));
    }
    assert!(matches!(
        feed.subscribe_with_watermark(Scope::Global, Some(0), || {}),
        Err(ResumeError::Gap { oldest: 2 })
    ));
    let (subscriber, watermark) = feed
        .subscribe_with_watermark(Scope::Global, None, || {})
        .unwrap();
    assert_eq!(watermark, 3);
    let session_id = id("ses_stream");
    for _ in 0..3 {
        let mut event = ephemeral("live_delta", Some("ses_stream"));
        event.data = ycoding_core::event_feed::Data::SessionTextDelta(Box::new(
            ycoding_core::event_feed::ephemeral::Fragment {
                session_id: session_id.clone(),
                assistant_message_id: ycoding_schema::session_message::Id::new("msg_stream")
                    .unwrap(),
                ordinal: ycoding_schema::schema::NonNegativeInt::new(0).unwrap(),
                delta: "x".into(),
            },
        ));
        feed.publish(event);
    }
    assert_eq!(subscriber.next().unwrap_err(), Overflow { capacity: 2 });
}

#[test]
fn durable_resume_pages_past_ring_and_merges_live_events_without_duplicates() {
    let store = support::store();
    let client = store.client();
    let feed = Feed::attach_with(&client, 2, 16);
    let session = id("ses_recovery");
    append_in_one_transaction(
        &client,
        (0..6)
            .map(|index| {
                pinned(
                    "ses_recovery",
                    &format!("evt_recovery_{index}"),
                    "session.pinned.1",
                )
            })
            .collect(),
    );
    assert!(matches!(
        feed.subscribe_with_watermark(Scope::Session(session.clone()), Some(0), || {}),
        Err(ResumeError::Gap { .. })
    ));
    let (subscriber, watermark) = feed
        .subscribe_durable_session(session.clone(), || {})
        .unwrap();
    assert_eq!(watermark.position, 6);
    assert_eq!(watermark.sequence, 5);
    append_in_one_transaction(
        &client,
        (6..8)
            .map(|index| {
                pinned(
                    "ses_recovery",
                    &format!("evt_recovery_{index}"),
                    "session.pinned.1",
                )
            })
            .collect(),
    );
    let mut after = -1;
    let mut sequences = Vec::new();
    while after < watermark.sequence {
        let page = watermark.page(after, 2).unwrap();
        after = page.last().unwrap().seq;
        sequences.extend(page.into_iter().map(|event| event.seq));
    }
    sequences.extend(
        drain(&subscriber)
            .iter()
            .filter_map(|item| match &item.payload {
                Payload::Durable(event) if event.seq > watermark.sequence => Some(event.seq),
                _ => None,
            }),
    );
    assert_eq!(sequences, (0..8).collect::<Vec<_>>());
}

#[test]
fn durable_resume_races_commits_and_keeps_the_session_boundary() {
    let store = support::store();
    let client = store.client();
    let feed = Feed::attach_with(&client, 4, 64);
    let session = id("ses_race");
    append_in_one_transaction(
        &client,
        (0..8)
            .map(|index| {
                pinned(
                    "ses_race",
                    &format!("evt_before_{index}"),
                    "session.pinned.1",
                )
            })
            .collect(),
    );
    let barrier = Arc::new(Barrier::new(2));
    let publisher = {
        let client = client.clone();
        let barrier = barrier.clone();
        thread::spawn(move || {
            barrier.wait();
            for index in 8..32 {
                append_in_one_transaction(
                    &client,
                    vec![pinned(
                        "ses_race",
                        &format!("evt_during_{index}"),
                        "session.pinned.1",
                    )],
                );
            }
        })
    };
    barrier.wait();
    let (subscriber, recovery) = feed.subscribe_durable_session(session, || {}).unwrap();
    let mut after = -1;
    let mut sequences = Vec::new();
    while after < recovery.sequence {
        let page = recovery.page(after, 3).unwrap();
        after = page.last().unwrap().seq;
        sequences.extend(page.into_iter().map(|event| event.seq));
    }
    publisher.join().unwrap();
    append_in_one_transaction(
        &client,
        vec![pinned("ses_other", "evt_other", "session.pinned.1")],
    );
    sequences.extend(
        drain(&subscriber)
            .iter()
            .filter_map(|item| match &item.payload {
                Payload::Durable(event) if event.seq > recovery.sequence => Some(event.seq),
                _ => None,
            }),
    );
    assert_eq!(sequences, (0..32).collect::<Vec<_>>());
}

#[test]
fn durable_resume_merges_a_racing_commit_while_an_independent_observer_is_stalled() {
    let store = support::store();
    let client = store.client();
    let (entered, observed) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    let proceed = Mutex::new(proceed);
    let _observation = client.observe_events(move |_| {
        entered.send(()).unwrap();
        let _ = proceed.lock().unwrap().recv();
        false
    });
    let feed = Feed::attach_with(&client, 8, 8);
    let write = client
        .submit(|tx| {
            tables::append(
                tx,
                &pinned("ses_delayed", "evt_delayed", "session.pinned.1"),
                None,
            )?;
            Ok(())
        })
        .unwrap();
    observed.recv_timeout(Duration::from_secs(5)).unwrap();
    let (subscriber, recovery) = feed
        .subscribe_durable_session(id("ses_delayed"), || {})
        .unwrap();
    assert_eq!(recovery.sequence, 0);
    let historical = recovery.page(-1, 2).unwrap();
    assert_eq!(historical[0].seq, 0);
    release.send(()).unwrap();
    write.wait().unwrap();
    assert!(feed.drain_notifications(Duration::from_secs(5)));
    let live = drain(&subscriber);
    assert_eq!(recovery.position + live.len() as u64, 1);
    assert!(live.iter().all(
        |item| matches!(&item.payload, Payload::Durable(event) if event.seq == historical[0].seq)
    ));
}

#[test]
fn durable_recovery_releases_its_snapshot_before_delivery() {
    let mut options = ycoding_store::Options::core();
    options.max_snapshots = 1;
    let store = ycoding_store::Store::disposable(
        options,
        ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
        ycoding_store::Metadata::new([11; 16], 1),
    )
    .unwrap();
    let feed = Feed::attach(&store.client());
    let (subscriber, recovery) = feed
        .subscribe_durable_session(id("ses_snapshot"), || {})
        .unwrap();
    assert_eq!(store.active_snapshots(), 0);
    let other = feed
        .subscribe_durable_session(id("ses_snapshot"), || {})
        .unwrap();
    assert_eq!(other.1.sequence, recovery.sequence);
    assert_eq!(store.active_snapshots(), 0);
    drop(recovery);
    assert!(
        feed.subscribe_durable_session(id("ses_snapshot"), || {})
            .is_ok()
    );
    drop(subscriber);
}

#[test]
fn durable_resume_reports_pruned_sequence_and_invalid_page() {
    let store = support::store();
    let client = store.client();
    let feed = Feed::attach_with(&client, 2, 4);
    let session = id("ses_pruned");
    append_in_one_transaction(
        &client,
        (0..3)
            .map(|index| {
                pinned(
                    "ses_pruned",
                    &format!("evt_pruned_{index}"),
                    "session.pinned.1",
                )
            })
            .collect(),
    );
    let (_, stable) = feed
        .subscribe_durable_session(session.clone(), || {})
        .unwrap();
    client
        .submit(|tx| remove_events(tx, &"ses_pruned".into(), |seq| seq == 0))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        stable
            .page(-1, 2)
            .unwrap()
            .iter()
            .map(|event| event.seq)
            .collect::<Vec<_>>(),
        [0, 1]
    );
    let (_, pruned) = feed.subscribe_durable_session(session, || {}).unwrap();
    assert!(matches!(
        pruned.page(-1, 2),
        Err(ycoding_core::event_feed::DurableResumeError::Gap { expected: 0 })
    ));
    assert!(matches!(
        pruned.page(-1, 0),
        Err(ycoding_core::event_feed::DurableResumeError::InvalidCursor)
    ));
    assert!(matches!(
        pruned.page(3, 2),
        Err(ycoding_core::event_feed::DurableResumeError::Ahead { latest: 2 })
    ));
}

#[compio::test]
async fn durable_resume_skips_fork_reserved_sequences_without_hiding_pruned_events() {
    let store = support::store();
    let client = store.client();
    let feed = Feed::attach_with(&client, 16, 16);
    client
        .submit(|tx| tables::SessionTable::put(tx, &support::record("ses_parent")))
        .unwrap()
        .wait()
        .unwrap();
    append_in_one_transaction(
        &client,
        (0..6)
            .map(|index| {
                pinned(
                    "ses_parent",
                    &format!("evt_parent_{index}"),
                    "session.pinned.1",
                )
            })
            .collect(),
    );
    let fork = Service::new(client.clone())
        .fork(&id("ses_parent"), None)
        .await
        .unwrap();
    let (_, reserved) = feed
        .subscribe_durable_session(fork.id.clone(), || {})
        .unwrap();
    assert_eq!(reserved.sequence, 5);
    assert_eq!(reserved.page(-1, 2).unwrap()[0].seq, 0);
    assert!(reserved.page(0, 2).unwrap().is_empty());

    let fork_name = fork.id.as_lossless().as_str().unwrap();
    append_in_one_transaction(
        &client,
        vec![pinned(
            fork_name,
            "evt_fork_after_reservation",
            "session.pinned.1",
        )],
    );
    let (_, advanced) = feed
        .subscribe_durable_session(fork.id.clone(), || {})
        .unwrap();
    assert_eq!(
        advanced
            .page(-1, 2)
            .unwrap()
            .iter()
            .map(|event| event.seq)
            .collect::<Vec<_>>(),
        [0, 6]
    );
    let aggregate = fork.id.as_lossless().clone();
    client
        .submit(move |tx| remove_events(tx, &aggregate, |seq| seq == 6))
        .unwrap()
        .wait()
        .unwrap();
    let (_, pruned) = feed
        .subscribe_durable_session(fork.id.clone(), || {})
        .unwrap();
    assert!(matches!(
        pruned.page(0, 2),
        Err(ycoding_core::event_feed::DurableResumeError::Gap { expected: 6 })
    ));
    let aggregate = fork.id.as_lossless().clone();
    client
        .submit(move |tx| remove_events(tx, &aggregate, |seq| seq < 7))
        .unwrap()
        .wait()
        .unwrap();
    let (_, missing_first) = feed.subscribe_durable_session(fork.id, || {}).unwrap();
    assert!(matches!(
        missing_first.page(-1, 2),
        Err(ycoding_core::event_feed::DurableResumeError::Gap { expected: 0 })
    ));
}

#[test]
fn durable_subscriber_drop_releases_a_feed_captured_by_its_wake() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    let captured_feed = feed.clone();
    let marker = Arc::new(());
    let weak = Arc::downgrade(&marker);
    let subscriber = feed
        .subscribe_durable_session(id("ses_drop"), move || {
            let _ = (&captured_feed, &marker);
        })
        .unwrap()
        .0;
    drop(feed);
    drop(subscriber);
    assert!(weak.upgrade().is_none());
}

#[test]
fn resume_reports_a_gap_when_the_cursor_fell_out_of_retention() {
    let store = support::store();
    let feed = Feed::attach_with(&store.client(), 2, 16);
    for index in 0..5 {
        feed.publish(ephemeral(&format!("eph_{index}"), None));
    }

    assert!(matches!(
        feed.subscribe(Scope::Global, Some(2), || {}),
        Err(ResumeError::Gap { oldest: 4 })
    ));
    let retained = feed.subscribe(Scope::Global, Some(3), || {}).unwrap();
    assert_eq!(positions(&drain(&retained)), [4, 5]);
}

#[test]
fn resume_reports_a_cursor_from_the_future() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    feed.publish(ephemeral("eph_1", None));

    assert!(matches!(
        feed.subscribe(Scope::Global, Some(9), || {}),
        Err(ResumeError::Ahead { latest: 1 })
    ));
}

#[test]
fn a_replay_larger_than_the_subscriber_capacity_is_a_gap() {
    let store = support::store();
    let feed = Feed::attach_with(&store.client(), 16, 2);
    for index in 0..5 {
        feed.publish(ephemeral(&format!("eph_{index}"), None));
    }

    assert!(matches!(
        feed.subscribe(Scope::Global, Some(0), || {}),
        Err(ResumeError::Gap { .. })
    ));
}

#[test]
fn a_slow_subscriber_overflows_without_blocking_publishers_or_other_subscribers() {
    let store = support::store();
    let feed = Feed::attach_with(&store.client(), 16, 2);
    let slow = live(&feed, Scope::Global);
    let fast = live(&feed, Scope::Global);
    let mut received = Vec::new();

    for index in 0..5 {
        feed.publish(ephemeral(&format!("eph_{index}"), None));
        received.extend(positions(&drain(&fast)));
    }

    assert_eq!(received, [1, 2, 3, 4, 5]);
    assert_eq!(slow.next().unwrap_err(), Overflow { capacity: 2 });
    assert_eq!(slow.next().unwrap_err(), Overflow { capacity: 2 });
    assert_eq!(feed.subscribers(), 1);
}

#[test]
fn dropping_a_subscriber_releases_it_and_later_events_are_not_retained_for_it() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    let subscriber = live(&feed, Scope::Global);
    assert_eq!(feed.subscribers(), 1);

    drop(subscriber);

    assert_eq!(feed.subscribers(), 0);
    feed.publish(ephemeral("eph_1", None));
    assert_eq!(feed.watermark(), 1);
}

#[test]
fn the_wake_callback_fires_once_per_matching_event_and_on_overflow() {
    let store = support::store();
    let feed = Feed::attach_with(&store.client(), 16, 1);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let subscriber = feed
        .subscribe(Scope::Session(id("ses_one")), None, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();

    feed.publish(ephemeral("eph_other", Some("ses_two")));
    assert!(feed.drain_notifications(Duration::from_secs(5)));
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    feed.publish(ephemeral("eph_1", Some("ses_one")));
    assert!(feed.drain_notifications(Duration::from_secs(5)));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    feed.publish(ephemeral("eph_2", Some("ses_one")));
    assert!(feed.drain_notifications(Duration::from_secs(5)));
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert_eq!(subscriber.next().unwrap_err(), Overflow { capacity: 1 });
}

#[compio::test]
async fn commits_keep_working_after_the_feed_is_dropped() {
    let store = support::store();
    let sessions = Service::new(store.client());
    drop(Feed::attach(&store.client()));

    sessions
        .publish(pinned("ses_one", "evt_a", "session.pinned.1"))
        .await
        .unwrap();
    let feed = Feed::attach(&store.client());
    let subscriber = live(&feed, Scope::Global);
    sessions
        .publish(pinned("ses_one", "evt_b", "session.unpinned.1"))
        .await
        .unwrap();

    assert!(feed.drain_notifications(Duration::from_secs(5)));
    let items = drain(&subscriber);
    assert_eq!(positions(&items), [1]);
    assert_eq!(durable(&items[0]).1, 1);
}

#[test]
fn idle_replay_does_not_pin_redb_and_detects_intervening_pruning() {
    let store = support::store();
    let client = store.client();
    let feed = Feed::attach(&client);
    append_in_one_transaction(
        &client,
        (0..3)
            .map(|index| pinned("ses_replay", &format!("evt_{index}"), "session.pinned.1"))
            .collect(),
    );
    let (_sub, recovery) = feed
        .subscribe_durable_session(id("ses_replay"), || {})
        .unwrap();
    assert_eq!(recovery.page(-1, 1).unwrap()[0].seq, 0);
    assert_eq!(client.active_snapshots(), 0);
    client
        .submit(|tx| {
            tx.delete::<tables::EventTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&"evt_1".into()),
            ]))
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(matches!(
        recovery.page(0, 2),
        Err(ycoding_core::event_feed::DurableResumeError::Gap { expected: 1 })
    ));
}

#[test]
fn stalled_wake_does_not_block_another_sessions_delivery() {
    let store = support::store();
    let feed = Feed::attach(&store.client());
    let (entered, waiting) = mpsc::sync_channel(1);
    let (release, held) = mpsc::sync_channel(1);
    let held = Mutex::new(held);
    let _slow = feed
        .subscribe(Scope::Session(id("ses_busy")), None, move || {
            entered.send(()).unwrap();
            let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(5));
        })
        .unwrap();
    let (signal, notified) = mpsc::sync_channel(1);
    let healthy = feed
        .subscribe(Scope::Session(id("ses_ok")), None, move || {
            signal.send(()).unwrap()
        })
        .unwrap();
    store
        .submit(|tx| {
            tables::append(
                tx,
                &pinned("ses_busy", "evt_busy", "session.pinned.1"),
                None,
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    store
        .submit(|tx| tables::append(tx, &pinned("ses_ok", "evt_ok", "session.pinned.1"), None))
        .unwrap()
        .wait()
        .unwrap();
    let progress = notified.recv_timeout(Duration::from_secs(1));
    let _ = release.send(());
    assert!(
        progress.is_ok(),
        "healthy session waited for a stalled wake"
    );
    assert_eq!(durable(&healthy.next().unwrap().unwrap()).0, "ses_ok");
}

#[test]
fn default_feed_is_shared_by_store_not_across_stores() {
    let store = support::store();
    let other = support::store();
    let diagnostics = Feed::attach(&store.client());
    let production = Feed::attach(&store.client());
    let watch = live(&diagnostics, Scope::Global);
    production.publish(ephemeral("evt_shared", None));
    assert_eq!(positions(&drain(&watch)), [1]);
    assert_eq!(Feed::attach(&other.client()).watermark(), 0);
}

#[test]
fn retired_feeds_release_their_observer_even_without_a_commit() {
    let store = support::store();
    for _ in 0..80 {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let feed = Feed::attach_with(&store.client(), 1, 1);
            feed.subscribe(Scope::Global, None, || {}).is_ok()
        }));
        assert!(
            matches!(result, Ok(true)),
            "an idle retired feed still consumed admission"
        );
    }
}

fn text_delta(delta: &str) -> ycoding_core::event_feed::Data {
    ycoding_core::event_feed::Data::SessionTextDelta(Box::new(
        ycoding_core::event_feed::ephemeral::Fragment {
            session_id: id("ses_writing"),
            assistant_message_id: ycoding_schema::session_message::Id::new("msg_writing").unwrap(),
            ordinal: ycoding_schema::schema::NonNegativeInt::new(0).unwrap(),
            delta: delta.into(),
        },
    ))
}

fn offset(item: &Item) -> Option<f64> {
    let Payload::Ephemeral(event) = &item.payload else {
        panic!("expected an ephemeral event, got {item:?}");
    };
    match event.metadata.as_ref()?.get(&"ycoding.offset".into())? {
        ycoding_schema::JsonValue::Number(value) => Some(*value),
        other => panic!("expected a number, got {other:?}"),
    }
}

fn written(feed: &Feed) -> Option<String> {
    feed.replies(&id("ses_writing"))
        .get(&LosslessString::from("msg_writing"))
        .map(|live| {
            ycoding_schema::stringify_json(&ycoding_schema::JsonValue::Object(live.clone()))
        })
}

#[test]
fn a_reply_being_written_is_readable_whole_and_its_deltas_say_where_they_belong() {
    let store = support::store();
    let feed = Feed::attach(&store);
    let subscriber = live(&feed, Scope::Session(id("ses_writing")));
    assert_eq!(written(&feed), None);
    feed.emit(text_delta("one 😀 "), None).unwrap();
    feed.emit(text_delta("two "), None).unwrap();
    assert_eq!(
        drain(&subscriber)
            .iter()
            .map(|item| offset(item))
            .collect::<Vec<_>>(),
        [Some(0.0), Some(7.0)]
    );
    assert_eq!(
        written(&feed).as_deref(),
        Some(r#"{"text":{"0":"one 😀 two "}}"#)
    );
    assert!(feed.replies(&id("ses_other")).is_empty());
}

#[test]
fn a_stored_part_step_or_retry_ends_what_the_feed_keeps_for_it() {
    let store = support::store();
    let feed = Feed::attach(&store);
    let stored = |event: &str, kind: &str, data: &str| NewEvent {
        id: event.into(),
        aggregate_id: "ses_writing".into(),
        created: 5,
        type_: kind.into(),
        data: parse_json(data).unwrap(),
    };
    feed.emit(text_delta("one "), None).unwrap();
    append_in_one_transaction(
        &store,
        vec![stored(
            "evt_started",
            "session.text.started.1",
            r#"{"sessionID":"ses_writing","assistantMessageID":"msg_writing","ordinal":0}"#,
        )],
    );
    assert_eq!(written(&feed).as_deref(), Some(r#"{"text":{"0":"one "}}"#));
    append_in_one_transaction(
        &store,
        vec![stored(
            "evt_ended",
            "session.text.ended.1",
            r#"{"sessionID":"ses_writing","assistantMessageID":"msg_writing","ordinal":0,"text":"one "}"#,
        )],
    );
    assert_eq!(written(&feed), None);
    for (event, kind) in [
        ("evt_step", "session.step.failed.1"),
        ("evt_retry", "session.retry.scheduled.1"),
    ] {
        feed.emit(text_delta("again "), None).unwrap();
        append_in_one_transaction(
            &store,
            vec![stored(
                event,
                kind,
                r#"{"sessionID":"ses_writing","assistantMessageID":"msg_writing"}"#,
            )],
        );
        assert_eq!(written(&feed), None, "{kind}");
    }
}
