mod support;

use maitake_sync::Mutex;
use prost::{Message, Name};
use std::time::{Duration, Instant};
use support::*;
use ycoding_core::event_feed::{Data, Ephemeral};
use ycoding_core::exec::{sleep, timeout};
use ycoding_core::ycoding_schema::parse_json;
use ycoding_protocol::{connection::Budgets, v5};
use ycoding_runtime::{LocalAuth, standard};

static SERIAL: Mutex<()> = Mutex::new(());

async fn bounded<F: std::future::Future>(future: F) -> F::Output {
    timeout(Duration::from_secs(60), future)
        .await
        .expect("test exceeded its time bound")
}

fn global() -> v5::Scope {
    v5::Scope {
        target: Some(v5::scope::Target::Global(v5::Empty {})),
    }
}

fn subscribe_request(scope: v5::Scope) -> Vec<u8> {
    v5::EventSubscribeRequest { scope }.encode_to_vec()
}

fn prompt_request(session: &str, id: &str) -> Vec<u8> {
    v5::SessionPromptRequest {
        params: v5::SessionPromptRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionPromptRequestPayload {
            text_upload: None,
            id: Some(text(id)),
            text: text("event probe"),
            files: None,
            agents: None,
            metadata: None,
            delivery: Some(v5::SessionPromptRequestPayloadDelivery::Queue as i32),
            resume: Some(false),
        },
    }
    .encode_to_vec()
}

fn log_request(session: &str, after: Option<u64>, follow: Option<bool>) -> Vec<u8> {
    v5::SessionLogRequest {
        params: v5::SessionLogRequestParams {
            session_id: text(session),
        },
        query: v5::SessionLogRequestQuery { after, follow },
    }
    .encode_to_vec()
}

async fn admit(client: &mut Client, session: &str, id: &str) {
    let _: v5::SessionPromptResult = success(
        client
            .call(
                "session.prompt",
                session_scope(session),
                prompt_request(session, id),
            )
            .await,
    );
}

struct Seen {
    aggregate: String,
    sequence: u64,
    input: String,
}

fn seen(client: &Client, prefix: &str) -> Vec<Seen> {
    client
        .batches
        .iter()
        .flat_map(|batch| batch.events.iter())
        .filter_map(|record| {
            let admitted = match record.event.type_name.as_str() {
                name if name == v5::PublicEvent::full_name() => {
                    let item = v5::PublicEvent::decode(record.event.payload.as_slice()).unwrap();
                    let Some(v5::public_event::Kind::SessionInputAdmitted(admitted)) = item.kind
                    else {
                        return None;
                    };
                    admitted
                }
                name if name == v5::SessionLogItem::full_name() => {
                    let item = v5::SessionLogItem::decode(record.event.payload.as_slice()).unwrap();
                    let Some(v5::session_log_item::Kind::Value15(admitted)) = item.kind else {
                        return None;
                    };
                    admitted
                }
                name => panic!("unexpected subscribed payload {name}"),
            };
            let input = units(&admitted.data.input_id);
            let durable = record.durable.as_ref().unwrap();
            input.starts_with(prefix).then(|| Seen {
                aggregate: durable.aggregate_id.clone(),
                sequence: durable.sequence,
                input,
            })
        })
        .collect()
}

async fn until(client: &mut Client, mut done: impl FnMut(&Client) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(client) {
        assert!(Instant::now() < deadline, "condition not reached in time");
        client.run_for(Duration::from_millis(50)).await;
    }
}

async fn location_baseline(session: &str) -> usize {
    let id = ycoding_core::ycoding_schema::session::Id::new(session).unwrap();
    world().core.locations.session_async(&id).await.unwrap();
    let mut count = world().core.events.subscribers();
    let mut unchanged = Instant::now();
    while unchanged.elapsed() < Duration::from_millis(500) {
        ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        let current = world().core.events.subscribers();
        if current != count {
            count = current;
            unchanged = Instant::now();
        }
    }
    count
}

async fn subscribers_settle_at(expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while world().core.events.subscribers() != expected {
        assert!(
            Instant::now() < deadline,
            "expected {expected} feed subscribers, found {}",
            world().core.events.subscribers()
        );
        sleep(Duration::from_millis(20)).await;
    }
}

#[compio::test]
async fn global_subscription_streams_committed_events_across_sessions_in_commit_order() {
    let _serial = SERIAL.lock().await;
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let id = client
            .send("event.subscribe", global(), subscribe_request(global()))
            .await;
        let sub = client.subscribe_events(&id, global()).await;
        assert!(!sub.is_empty());

        let order = [
            ("ses_prompt", "msg_ev_order_1"),
            ("ses_retry", "msg_ev_order_2"),
            ("ses_prompt", "msg_ev_order_3"),
            ("ses_retry", "msg_ev_order_4"),
        ];
        for (session, input) in order {
            admit(&mut client, session, input).await;
        }
        until(&mut client, |client| {
            seen(client, "msg_ev_order_").len() == 4
        })
        .await;

        let received = seen(&client, "msg_ev_order_");
        assert_eq!(
            received
                .iter()
                .map(|event| (event.aggregate.as_str(), event.input.as_str()))
                .collect::<Vec<_>>(),
            order
        );
        let per_session = |session: &str| {
            received
                .iter()
                .filter(|event| event.aggregate == session)
                .map(|event| event.sequence)
                .collect::<Vec<_>>()
        };
        for session in ["ses_prompt", "ses_retry"] {
            let sequences = per_session(session);
            assert_eq!(sequences.len(), 2);
            assert!(sequences[0] < sequences[1], "{session}: {sequences:?}");
        }
        assert!(client.close.is_none());
        assert!(client.resyncs.is_empty());
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn session_subscription_receives_only_its_session() {
    let _serial = SERIAL.lock().await;
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let scope = session_scope("ses_conflict_a");
        let id = client
            .send(
                "event.subscribe",
                global(),
                subscribe_request(scope.clone()),
            )
            .await;
        client.subscribe_events(&id, scope).await;

        admit(&mut client, "ses_conflict_b", "msg_ev_scope_other").await;
        admit(&mut client, "ses_conflict_a", "msg_ev_scope_mine").await;
        until(&mut client, |client| {
            seen(client, "msg_ev_scope_").len() == 1
        })
        .await;
        client.run_for(Duration::from_millis(300)).await;

        let received = seen(&client, "msg_ev_scope_");
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].aggregate, "ses_conflict_a");
        assert_eq!(received[0].input, "msg_ev_scope_mine");
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn unsupported_or_unknown_targets_are_rejected_before_a_subscription_exists() {
    let _serial = SERIAL.lock().await;
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let baseline = world().core.events.subscribers();
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        for target in [
            machine(),
            v5::Scope {
                target: Some(v5::scope::Target::Workspace("wrk_one".into())),
            },
            session_scope("ses_does_not_exist"),
        ] {
            let payload = rejected(
                client
                    .call("event.subscribe", global(), subscribe_request(target))
                    .await,
            );
            let error = v5::InvalidRequestError::decode(payload.payload.as_slice()).unwrap();
            assert!(!units(&error.message).is_empty());
        }
        assert_eq!(world().core.events.subscribers(), baseline);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn unsubscribe_ends_the_stream_and_releases_the_feed_subscriber() {
    let _serial = SERIAL.lock().await;
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let baseline = location_baseline("ses_auto").await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let id = client
            .send("event.subscribe", global(), subscribe_request(global()))
            .await;
        let sub = client.subscribe_events(&id, global()).await;
        admit(&mut client, "ses_auto", "msg_ev_unsub_1").await;
        until(&mut client, |client| {
            seen(client, "msg_ev_unsub_").len() == 1
        })
        .await;
        assert_eq!(world().core.events.subscribers(), baseline + 1);

        let _: v5::EventUnsubscribeResult = success(
            client
                .call(
                    "event.unsubscribe",
                    global(),
                    v5::EventUnsubscribeRequest {
                        subscription_id: sub.clone(),
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        until(&mut client, |client| client.ended == vec![sub.clone()]).await;
        subscribers_settle_at(baseline).await;

        admit(&mut client, "ses_auto", "msg_ev_unsub_2").await;
        client.run_for(Duration::from_millis(300)).await;
        assert_eq!(seen(&client, "msg_ev_unsub_").len(), 1);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn disconnect_releases_the_feed_subscriber_and_a_reconnect_resumes_from_the_durable_cursor() {
    let _serial = SERIAL.lock().await;
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let baseline = location_baseline("ses_interrupt").await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let id = client
            .send("event.subscribe", global(), subscribe_request(global()))
            .await;
        client.subscribe_events(&id, global()).await;
        subscribers_settle_at(baseline + 1).await;
        admit(&mut client, "ses_interrupt", "msg_ev_resume_1").await;
        until(&mut client, |client| {
            seen(client, "msg_ev_resume_").len() == 1
        })
        .await;
        let cursor = seen(&client, "msg_ev_resume_")[0].sequence;

        drop(client);
        subscribers_settle_at(baseline).await;

        let mut other = Client::open(server.address(), &[]).await.unwrap();
        admit(&mut other, "ses_interrupt", "msg_ev_resume_2").await;
        let id = other
            .send(
                "event.subscribe",
                global(),
                subscribe_request(session_scope("ses_interrupt")),
            )
            .await;
        other
            .subscribe_events(&id, session_scope("ses_interrupt"))
            .await;
        let log = other
            .send(
                "session.log",
                session_scope("ses_interrupt"),
                log_request("ses_interrupt", Some(cursor), Some(true)),
            )
            .await;
        other
            .subscribe_log(&log, session_scope("ses_interrupt"))
            .await;
        admit(&mut other, "ses_interrupt", "msg_ev_resume_3").await;
        until(&mut other, |client| {
            seen(client, "msg_ev_resume_")
                .iter()
                .filter(|event| event.input == "msg_ev_resume_3")
                .count()
                >= 2
        })
        .await;

        let replayed = seen(&other, "msg_ev_resume_");
        let count = |input: &str| replayed.iter().filter(|event| event.input == input).count();
        assert_eq!(count("msg_ev_resume_1"), 0, "events at or below the cursor");
        assert_eq!(
            count("msg_ev_resume_2"),
            1,
            "gap-free replay after the cursor"
        );
        assert_eq!(
            count("msg_ev_resume_3"),
            2,
            "once per stream, never duplicated"
        );
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn reconnect_reconciles_an_unacknowledged_prompt_by_its_durable_identity() {
    let _serial = SERIAL.lock().await;
    bounded(async {
        const SESSION: &str = "ses_prompt_reconnect";
        const OTHER: &str = "ses_prompt_reconnect_other";
        const BEFORE: &str = "msg_ack_before";
        const AFTER: &str = "msg_ack_after";
        insert_session(SESSION, "/project", None).await;
        insert_session(OTHER, "/project", None).await;
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let address = server.address();
        let scope = session_scope(SESSION);
        let draft_client = Client::open(address, &[]).await.unwrap();
        let unsent = prompt_request(SESSION, BEFORE);
        drop(draft_client);

        let mut observer = Client::open(address, &[]).await.unwrap();
        let pending_request = v5::SessionPendingListRequest {
            include_edit_revision: None,
            params: v5::SessionPendingListRequestParams {
                session_id: text(SESSION),
            },
        }
        .encode_to_vec();
        let pending: v5::SessionPendingListResult = success(
            observer
                .call(
                    "session.pending.list",
                    scope.clone(),
                    pending_request.clone(),
                )
                .await,
        );
        assert!(pending.data.items.is_empty());
        let subscription = observer
            .send(
                "event.subscribe",
                global(),
                subscribe_request(scope.clone()),
            )
            .await;
        observer
            .subscribe_events(&subscription, scope.clone())
            .await;

        let mut sender = Client::open(address, &[]).await.unwrap();
        let confirmed: v5::SessionPromptResult =
            success(sender.call("session.prompt", scope.clone(), unsent).await);
        assert_eq!(units(&confirmed.data.id), BEFORE);
        sender
            .send(
                "session.prompt",
                scope.clone(),
                prompt_request(SESSION, AFTER),
            )
            .await;
        until(&mut observer, |client| seen(client, "msg_ack_").len() == 2).await;
        drop(sender);

        let mut replacement = Client::open(address, &[]).await.unwrap();
        let pending: v5::SessionPendingListResult = success(
            replacement
                .call("session.pending.list", scope.clone(), pending_request)
                .await,
        );
        let admissions = seen(&observer, "msg_ack_");
        let received = pending
            .data
            .items
            .iter()
            .map(|item| {
                let Some(v5::session_pending_info::Kind::Value1(user)) = &item.kind else {
                    panic!("expected a pending user prompt");
                };
                (units(&user.id), user.admitted_seq)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            received,
            [
                (BEFORE.into(), admissions[0].sequence),
                (AFTER.into(), admissions[1].sequence)
            ]
        );
        assert!(admissions[0].sequence < admissions[1].sequence);
        let conflict = rejected(
            replacement
                .call(
                    "session.prompt",
                    session_scope(OTHER),
                    prompt_request(OTHER, AFTER),
                )
                .await,
        );
        assert_eq!(conflict.type_name, v5::ConflictError::full_name());
        let log = replacement
            .send(
                "session.log",
                scope.clone(),
                log_request(SESSION, None, Some(false)),
            )
            .await;
        let log = replacement.subscribe_log(&log, scope).await;
        until(&mut replacement, |client| client.ended.contains(&log)).await;
        assert_eq!(
            seen(&replacement, "msg_ack_")
                .into_iter()
                .map(|entry| (entry.input, entry.sequence))
                .collect::<Vec<_>>(),
            received
        );
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn log_follow_is_driven_by_the_feed_and_releases_it_on_disconnect() {
    let _serial = SERIAL.lock().await;
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let baseline = location_baseline("ses_files").await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let log = client
            .send(
                "session.log",
                session_scope("ses_files"),
                log_request("ses_files", None, Some(true)),
            )
            .await;
        client.subscribe_log(&log, session_scope("ses_files")).await;
        subscribers_settle_at(baseline + 1).await;

        admit(&mut client, "ses_files", "msg_ev_follow_1").await;
        until(&mut client, |client| {
            seen(client, "msg_ev_follow_").len() == 1
        })
        .await;

        drop(client);
        subscribers_settle_at(baseline).await;
        server.shutdown().await.unwrap();
    })
    .await;
}

fn interaction(session: &str, index: usize) -> Ephemeral {
    let data = Data::decode(
        "session.interaction.changed",
        &parse_json(&format!(
            r#"{{"sessionID":"{session}","generation":"12345678-1234-4234-8234-{index:012}"}}"#
        ))
        .unwrap(),
    )
    .unwrap();
    Ephemeral {
        id: format!("evt_overflow_{session}_{index}").into(),
        created: 42,
        session: data.session().unwrap(),
        data,
        location: None,
        metadata: None,
    }
}

fn ephemeral_ids(client: &Client, subscription: &str) -> Vec<String> {
    client
        .batches
        .iter()
        .filter(|batch| batch.subscription_id == subscription)
        .flat_map(|batch| &batch.events)
        .filter(|record| record.durable.is_none())
        .map(|record| record.event_id.clone())
        .collect()
}

fn durable_sequences(client: &Client, subscription: &str) -> Vec<u64> {
    client
        .batches
        .iter()
        .filter(|batch| batch.subscription_id == subscription)
        .flat_map(|batch| &batch.events)
        .filter(|record| !record.event_id.starts_with("log-synced-"))
        .filter_map(|record| record.durable.as_ref().map(|durable| durable.sequence))
        .collect()
}

async fn waits(label: &str, client: &mut Client, mut done: impl FnMut(&Client) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(client) {
        assert!(Instant::now() < deadline, "not reached in time: {label}");
        client.run_for(Duration::from_millis(50)).await;
    }
}

#[compio::test]
async fn an_overflowing_subscription_ends_alone_and_resumes_from_the_durable_cursor() {
    const SESSION: &str = "ses_interrupt";
    const BEFORE_SIBLING: usize = 3_500;
    const AFTER_SIBLING: usize = 2_000;
    let _serial = SERIAL.lock().await;
    let log = runtime_log();
    bounded(async {
        let mut configured = services(LocalAuth::disabled(), true);
        configured.budgets = Budgets {
            event_queue_count: 16,
            ..Budgets::default()
        };
        let server = start(configured, standard().unwrap()).await;
        let baseline = location_baseline(SESSION).await;
        let mut slow = Client::open_with(
            server.address(),
            &[],
            Budgets {
                event_window_bytes: 64 * 1024,
                ..Budgets::default()
            },
        )
        .await
        .unwrap();
        let scope = session_scope(SESSION);
        let id = slow
            .send(
                "event.subscribe",
                global(),
                subscribe_request(scope.clone()),
            )
            .await;
        let overflowing = slow.subscribe_events(&id, scope.clone()).await;
        admit(&mut slow, SESSION, "msg_ev_gap_1").await;
        waits("first durable event seen", &mut slow, |client| {
            seen(client, "msg_ev_gap_").len() == 1
        })
        .await;
        let cursor = seen(&slow, "msg_ev_gap_")[0].sequence;

        slow.hold = true;
        for index in 0..BEFORE_SIBLING {
            world().core.events.publish(interaction(SESSION, index));
        }
        let id = slow
            .send(
                "event.subscribe",
                global(),
                subscribe_request(scope.clone()),
            )
            .await;
        let sibling = slow.subscribe_events(&id, scope.clone()).await;
        subscribers_settle_at(baseline + 2).await;
        for index in BEFORE_SIBLING..BEFORE_SIBLING + AFTER_SIBLING {
            world().core.events.publish(interaction(SESSION, index));
        }
        subscribers_settle_at(baseline + 1).await;

        slow.release_held_events();
        waits(
            "connection closed or the overflowing stream ended",
            &mut slow,
            |client| client.close.is_some() || client.ended.contains(&overflowing),
        )
        .await;
        assert!(
            slow.close.is_none(),
            "the overflow must not close the connection: {:?}",
            slow.close
        );
        assert_eq!(slow.ended, vec![overflowing.clone()]);
        log.wait_for(&[
            "event stream ended because its subscriber overflowed",
            &format!("subscription={overflowing}"),
        ])
        .await;
        assert!(slow.resyncs.is_empty(), "no scope-wide resync is allowed");
        let delivered = ephemeral_ids(&slow, &overflowing).len();
        assert!(delivered < BEFORE_SIBLING + AFTER_SIBLING);

        admit(&mut slow, SESSION, "msg_ev_gap_2").await;
        world()
            .core
            .events
            .publish(interaction(SESSION, BEFORE_SIBLING + AFTER_SIBLING));
        let expected = (BEFORE_SIBLING..=BEFORE_SIBLING + AFTER_SIBLING)
            .map(|index| format!("evt_overflow_{SESSION}_{index}"))
            .collect::<Vec<_>>();
        waits(
            "sibling receives its ephemeral events in order",
            &mut slow,
            |client| ephemeral_ids(client, &sibling).len() == expected.len(),
        )
        .await;
        assert_eq!(ephemeral_ids(&slow, &sibling), expected);
        assert!(slow.close.is_none());
        assert_eq!(slow.ended, vec![overflowing.clone()]);

        let log = slow
            .send(
                "session.log",
                session_scope(SESSION),
                log_request(SESSION, Some(cursor), Some(true)),
            )
            .await;
        let replay = slow.subscribe_log(&log, session_scope(SESSION)).await;
        waits(
            "replay delivers the missed durable event",
            &mut slow,
            |client| {
                seen(client, "msg_ev_gap_2")
                    .iter()
                    .any(|event| event.sequence > cursor)
            },
        )
        .await;
        admit(&mut slow, SESSION, "msg_ev_gap_3").await;
        waits(
            "replay and sibling both deliver the live event",
            &mut slow,
            |client| seen(client, "msg_ev_gap_3").len() == 2,
        )
        .await;
        let sequences = durable_sequences(&slow, &replay);
        assert!(
            sequences.iter().all(|sequence| *sequence > cursor)
                && sequences.windows(2).all(|pair| pair[0] < pair[1]),
            "replay is strictly increasing and starts after the cursor: {sequences:?}"
        );
        let heard = seen(&slow, "msg_ev_gap_");
        let count = |input: &str| heard.iter().filter(|event| event.input == input).count();
        assert_eq!(count("msg_ev_gap_1"), 1, "nothing at or below the cursor");
        assert_eq!(
            count("msg_ev_gap_2"),
            2,
            "sibling stream plus the one replay"
        );
        assert_eq!(
            count("msg_ev_gap_3"),
            2,
            "sibling stream plus the one replay"
        );

        let _: v5::EventUnsubscribeResult = success(
            slow.call(
                "event.unsubscribe",
                global(),
                v5::EventUnsubscribeRequest {
                    subscription_id: sibling.clone(),
                }
                .encode_to_vec(),
            )
            .await,
        );
        waits("sibling stream ended by unsubscribe", &mut slow, |client| {
            client.ended.contains(&sibling)
        })
        .await;
        assert!(slow.close.is_none());
        assert!(slow.resyncs.is_empty());
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
#[ignore = "loopback event.subscribe latency under concurrent subscription churn"]
async fn delivery_during_concurrent_resubscription() {
    const SESSION: &str = "ses_interrupt";
    let _serial = SERIAL.lock().await;
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let baseline = world().core.events.subscribers();
        let address = server.address();
        let mut primary = Client::open(address, &[]).await.unwrap();
        let mut sibling = Client::open(address, &[]).await.unwrap();
        let scope = session_scope(SESSION);
        let id = primary
            .send(
                "event.subscribe",
                global(),
                subscribe_request(scope.clone()),
            )
            .await;
        let sub = primary.subscribe_events(&id, scope).await;
        let churn = async {
            for _ in 0..20 {
                let id = sibling
                    .send("event.subscribe", global(), subscribe_request(global()))
                    .await;
                let subscription_id = sibling.subscribe_events(&id, global()).await;
                let _: v5::EventUnsubscribeResult = success(
                    sibling
                        .call(
                            "event.unsubscribe",
                            global(),
                            v5::EventUnsubscribeRequest {
                                subscription_id: subscription_id.clone(),
                            }
                            .encode_to_vec(),
                        )
                        .await,
                );
                while !sibling.ended.contains(&subscription_id) {
                    sibling.step().await;
                    assert!(sibling.close.is_none());
                }
            }
        };
        let receive = async {
            let mut samples = Vec::new();
            let mut peak_retained = 0;
            for burst in 0..40 {
                let mut sent = Vec::new();
                for offset in 0..8 {
                    let item = interaction(SESSION, burst * 8 + offset);
                    sent.push((item.id.to_utf8().unwrap(), Instant::now()));
                    world().core.events.publish(item);
                }
                let mut delivered = 0;
                while delivered < sent.len() {
                    primary.step().await;
                    let received = Instant::now();
                    peak_retained = peak_retained.max(primary.connection.stats().retained_bytes);
                    assert!(primary.close.is_none());
                    for batch in primary.batches.drain(..) {
                        assert_eq!(batch.subscription_id, sub);
                        for record in batch.events {
                            let (expected, start) = &sent[delivered];
                            assert_eq!(&record.event_id, expected);
                            if burst >= 5 {
                                samples.push(received.duration_since(*start).as_micros());
                            }
                            delivered += 1;
                        }
                    }
                }
            }
            println!(
                "client_peak_retained_bytes={peak_retained} final_stats={:?}",
                primary.connection.stats()
            );
            samples.sort_unstable();
            let percentile = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
            println!(
                "feed_to_client_us count={} p50={} p95={} p99={}",
                samples.len(),
                percentile(50),
                percentile(95),
                percentile(99)
            );
        };
        futures_util::join!(churn, receive);
        drop((sibling, primary));
        subscribers_settle_at(baseline).await;
        server.shutdown().await.unwrap();
    })
    .await;
}

#[cfg(target_os = "linux")]
#[compio::test]
#[ignore = "Linux idle connection driver context switches"]
async fn idle_connection_wakeups() {
    fn driver_switches() -> (usize, u64) {
        std::fs::read_dir("/proc/self/task")
            .unwrap()
            .flatten()
            .filter_map(|entry| std::fs::read_to_string(entry.path().join("status")).ok())
            .filter(|status| {
                status
                    .lines()
                    .next()
                    .is_some_and(|name| name.contains("ycoding-v5-conn"))
            })
            .fold((0, 0), |(count, total), status| {
                let switches = status
                    .lines()
                    .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
                    .unwrap()
                    .trim()
                    .parse::<u64>()
                    .unwrap();
                (count + 1, total + switches)
            })
    }
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut clients = Vec::new();
        for _ in 0..8 {
            clients.push(Client::open(server.address(), &[]).await.unwrap());
        }
        sleep(Duration::from_millis(200)).await;
        let before = driver_switches();
        let start = Instant::now();
        sleep(Duration::from_secs(1)).await;
        let after = driver_switches();
        assert_eq!((before.0, after.0), (clients.len(), clients.len()));
        println!(
            "idle_connections={} interval_ms={} voluntary_switches={}",
            after.0,
            start.elapsed().as_millis(),
            after.1 - before.1
        );
        for client in &mut clients {
            let _: v5::HealthGetResult = success(
                client
                    .call(
                        "health.get",
                        v5::Scope {
                            target: Some(v5::scope::Target::Machine(v5::Empty {})),
                        },
                        v5::HealthGetRequest {}.encode_to_vec(),
                    )
                    .await,
            );
        }
        drop(clients);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn replay_advances_across_pages_containing_only_internal_events() {
    use ycoding_core::ycoding_store::session::{self as journal, NewEvent};
    const SESSION: &str = "ses_filtered_pages";
    let _serial = SERIAL.lock().await;
    insert_session(SESSION, "/synthetic", None).await;
    world()
        .store
        .submit(|tx| {
            for index in 0..192 {
                journal::append(
                    tx,
                    &NewEvent {
                        id: format!("evt_filtered_{index}").into(),
                        aggregate_id: SESSION.into(),
                        created: 42,
                        type_: "session.profile.bound.1".into(),
                        data: parse_json(r#"{"sessionID":"ses_filtered_pages"}"#).unwrap(),
                    },
                    None,
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let scope = session_scope(SESSION);
    let id = client
        .send(
            "session.log",
            scope.clone(),
            log_request(SESSION, None, Some(false)),
        )
        .await;
    let replay = client.subscribe_log(&id, scope).await;
    timeout(Duration::from_secs(3), async {
        while !client.ended.contains(&replay) {
            client.step().await;
            assert!(client.close.is_none());
        }
    })
    .await
    .unwrap();
    let records: Vec<_> = client
        .batches
        .iter()
        .filter(|b| b.subscription_id == replay)
        .flat_map(|b| &b.events)
        .collect();
    assert_eq!(records.len(), 1);
    assert!(records[0].event_id.starts_with("log-synced-"));
    let watermark = world()
        .core
        .sessions
        .log(
            &ycoding_core::ycoding_schema::session::Id::new(SESSION).unwrap(),
            None,
            1,
        )
        .unwrap()
        .watermark
        .unwrap();
    assert_eq!(
        records[0].durable.as_ref().unwrap().sequence,
        watermark as u64
    );
    server.shutdown().await.unwrap();
}
