mod child_output {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/child_output/mod.rs"
    ));
}

#[path = "support/native_link.rs"]
mod native_link;
#[path = "support/process.rs"]
mod process;
mod support;

use maitake_sync::Mutex;
use native_link::{Condition, Link};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use support::{insert_session, services, start, world};
use ycoding_client::{Client, Domain, Endpoint, Scope, Subscription, from_json, to_json};
use ycoding_core::{
    event_feed::Feed,
    exec::{sleep, timeout},
    ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, parse_json, stringify_json},
    ycoding_store::session::{NewEvent, append, latest_sequence},
};
use ycoding_protocol::limits;
use ycoding_runtime::{LocalAuth, Server, standard};

const WAIT: Duration = Duration::from_secs(10);
static SERIAL: Mutex<()> = Mutex::new(());

async fn serve(feed: &Feed) -> (Server, Client) {
    let mut configured = services(LocalAuth::with_password("secret"), true);
    configured.core.as_mut().unwrap().events = feed.clone();
    let server = start(configured, standard().unwrap()).await;
    let origin = format!("http://{}", server.address());
    let client = Client::connect(Endpoint::explicit(&origin, Some("secret".into())).unwrap())
        .await
        .unwrap();
    assert!(client.supports_tracks());
    (server, client)
}

async fn rename(session: &str, event: &str, title: &str) {
    let (session, event, title) = (session.to_owned(), event.to_owned(), title.to_owned());
    world()
        .store
        .submit(move |tx| {
            append(
                tx,
                &NewEvent {
                    id: event.into(),
                    aggregate_id: session.clone().into(),
                    created: 1_000,
                    type_: "session.renamed.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &LosslessString::from(session.as_str()))
                        .field("title", &LosslessString::from(title.as_str()))
                        .finish(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

fn text(event: Domain) -> String {
    stringify_json(&to_json(event).unwrap())
}

/// Reads durable events until one mentions `marker`.
async fn receive(subscription: &mut Subscription, marker: &str) {
    timeout(WAIT, async {
        loop {
            let event = subscription
                .next()
                .await
                .expect("live track failed")
                .expect("live track ended");
            if text(event).contains(marker) {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {marker}"));
}

fn percentile(sorted: &[Duration], percent: usize) -> Duration {
    sorted[(sorted.len() * percent / 100).min(sorted.len() - 1)]
}

async fn health(client: &Client) {
    let health = timeout(
        WAIT,
        client.call(
            "health.get",
            Scope::Machine,
            from_json(parse_json("{}").unwrap()),
        ),
    )
    .await
    .expect("health.get timed out")
    .expect("health.get failed");
    assert_ne!(health, Domain::Null);
}

async fn quiesce(feed: &Feed, expected: usize) -> Duration {
    let started = Instant::now();
    while feed.subscribers() != expected {
        assert!(
            started.elapsed() < WAIT,
            "feed still holds {} subscribers, expected {expected}",
            feed.subscribers()
        );
        sleep(Duration::from_millis(5)).await;
    }
    started.elapsed()
}

async fn session_over_link(
    session: &str,
    exercise: impl AsyncFnOnce(&Link, &Client, &mut Subscription),
) {
    let _serial = SERIAL.lock().await;
    insert_session(session, "/project", None).await;
    let feed = Feed::attach(&world().store);
    let (server, direct) = serve(&feed).await;
    let baseline = feed.subscribers();
    let result = timeout(
        WAIT * 2,
        Link::run(&direct, async |link, client| {
            let mut live = client.subscribe_session(session).await.unwrap();
            exercise(link, client, &mut live).await;
            drop(live);
            quiesce(&feed, baseline).await;
            health(client).await;
        }),
    )
    .await;
    direct.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    result.expect("native link scenario timed out");
}

fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    let JsonValue::Object(object) = value else {
        panic!("expected object containing {key}");
    };
    object
        .get(&key.into())
        .unwrap_or_else(|| panic!("missing {key}"))
}

async fn publish(session: &str, seq: usize, body: &str) {
    let event = world()
        .core
        .sessions
        .publish(NewEvent {
            id: format!("evt_{session}_{seq}").into(),
            aggregate_id: session.into(),
            created: 1_000 + seq as i64,
            type_: "session.synthetic.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", session)
                .field("text", body)
                .finish(),
        })
        .await
        .unwrap();
    assert_eq!(event.seq, seq as i64);
}

async fn expect_message(live: &mut Subscription, session: &str, seq: usize, body: &str) {
    let event = to_json(live.next().await.unwrap().expect("live track ended")).unwrap();
    assert_eq!(
        field(&event, "id"),
        &JsonValue::String(format!("evt_{session}_{seq}").into())
    );
    let durable = field(&event, "durable");
    assert_eq!(
        field(durable, "aggregateID"),
        &JsonValue::String(session.into())
    );
    assert_eq!(field(durable, "seq"), &JsonValue::Number(seq as f64));
    assert_eq!(
        field(field(&event, "data"), "text"),
        &JsonValue::String(body.into())
    );
}

async fn expect_snapshot(client: &Client, session: &str, expected: &[&str]) {
    let request = from_json(
        parse_json(&format!(
            r#"{{"params":{{"sessionID":"{session}"}},"query":{{}}}}"#
        ))
        .unwrap(),
    );
    let snapshot = to_json(
        client
            .call("session.snapshot", Scope::Session(session.into()), request)
            .await
            .unwrap(),
    )
    .unwrap();
    let data = field(&snapshot, "data");
    assert_eq!(
        field(data, "sourceEpoch"),
        &JsonValue::String(client.source_epoch().into())
    );
    assert_eq!(
        field(field(data, "session"), "id"),
        &JsonValue::String(session.into())
    );
    let watermark = field(data, "watermark");
    assert_eq!(
        field(watermark, "aggregateID"),
        &JsonValue::String(session.into())
    );
    assert_eq!(
        field(watermark, "seq"),
        &JsonValue::Number((expected.len() - 1) as f64)
    );
    let JsonValue::Array(messages) = field(data, "messages") else {
        panic!("missing snapshot messages");
    };
    assert_eq!(messages.len(), expected.len());
    for (seq, (message, body)) in messages.iter().zip(expected).enumerate() {
        assert_eq!(
            field(message, "id"),
            &JsonValue::String(format!("msg_{session}_{seq}").into())
        );
        assert_eq!(field(message, "text"), &JsonValue::String((*body).into()));
    }
}

#[compio::test]
async fn native_session_survives_delay_jitter_packet_loss_and_bandwidth_limit() {
    let session = "ses_native_shaping";
    session_over_link(session, async |link, client, live| {
        let conditions = [
            Condition::Delay,
            Condition::Jitter,
            Condition::Loss,
            Condition::Limited,
        ];
        let bodies = conditions.map(|condition| format!("{condition:?}-{}", "x".repeat(8192)));
        for (seq, condition) in conditions.into_iter().enumerate() {
            let body = &bodies[seq];
            link.set(condition);
            let started = Instant::now();
            publish(session, seq, body).await;
            expect_message(live, session, seq, body).await;
            let elapsed = started.elapsed();
            let traffic = link.set(Condition::Clear);
            eprintln!("native {condition:?}: {traffic:?}, commit to delivery {elapsed:?}");
            assert!(traffic.downstream >= 2);
            match condition {
                Condition::Delay => assert!(elapsed >= Duration::from_millis(10)),
                Condition::Jitter => {
                    assert!(traffic.delays.into_iter().all(|count| count > 0));
                    assert!(elapsed >= Duration::from_millis(10));
                }
                Condition::Loss => assert_eq!(traffic.dropped, 1),
                Condition::Limited => {
                    assert!(traffic.paced_bytes >= body.len());
                    assert!(elapsed >= Duration::from_secs_f64(body.len() as f64 / 125_000.0));
                }
                _ => unreachable!(),
            }
        }
        expect_snapshot(client, session, &bodies.each_ref().map(String::as_str)).await;
    })
    .await;
}

#[compio::test]
async fn native_session_recovers_pending_rpc_and_ordered_history_after_link_interruption() {
    let session = "ses_native_outage";
    session_over_link(session, async |link, client, live| {
        let bodies = ["before", "during-one", "during-two", "after"];
        publish(session, 0, bodies[0]).await;
        expect_message(live, session, 0, bodies[0]).await;
        link.set(Condition::Interrupted);
        let mut pending = std::pin::pin!(health(client));
        assert!(futures_util::poll!(&mut pending).is_pending());
        publish(session, 1, bodies[1]).await;
        publish(session, 2, bodies[2]).await;
        let (traffic, restored) = {
            let mut first = std::pin::pin!(expect_message(live, session, 1, bodies[1]));
            assert!(
                timeout(Duration::from_millis(200), &mut first)
                    .await
                    .is_err()
            );
            assert!(futures_util::poll!(&mut pending).is_pending());
            let traffic = link.set(Condition::Clear);
            assert!(traffic.upstream > 0 && traffic.downstream > 0);
            assert_eq!(traffic.dropped, traffic.upstream + traffic.downstream);
            let restored = Instant::now();
            futures_util::join!(pending, first);
            (traffic, restored)
        };
        expect_message(live, session, 2, bodies[2]).await;
        expect_snapshot(client, session, &bodies[..3]).await;
        eprintln!(
            "native interruption: {traffic:?}, restored to consistent snapshot in {:?}",
            restored.elapsed()
        );
        publish(session, 3, bodies[3]).await;
        expect_message(live, session, 3, bodies[3]).await;
        expect_snapshot(client, session, &bodies).await;
    })
    .await;
}

#[compio::test]
async fn recovery_native_silent_udp_loss_retires_one_generation_without_a_route_signal() {
    let _serial = SERIAL.lock().await;
    let session = "ses_silent_native";
    insert_session(session, "/project", None).await;
    let feed = Feed::attach(&world().store);
    let (server, direct) = serve(&feed).await;
    let baseline = feed.subscribers();
    let retired = Cell::new(false);
    timeout(
        WAIT * 2,
        Link::run(&direct, async |link, client| {
            let mut live = client.subscribe_session(session).await.unwrap();
            publish(session, 0, "prior").await;
            expect_message(&mut live, session, 0, "prior").await;
            health(client).await;
            link.set(Condition::Interrupted);
            let failed = Instant::now();
            let silence = Duration::from_millis(ycoding_protocol::connection::PONG_TIMEOUT_MS);
            let result = timeout(silence + Duration::from_secs(1), async {
                let (reply, event) = futures_util::join!(
                    client.call(
                        "health.get",
                        Scope::Machine,
                        from_json(parse_json("{}").unwrap())
                    ),
                    live.next(),
                );
                assert!(matches!(reply, Err(ycoding_client::Error::Unknown)));
                assert!(matches!(
                    event,
                    Err(ycoding_client::Error::StreamInterrupted)
                ));
                assert!(live.next().await.unwrap().is_none());
                assert!(matches!(
                    client
                        .call(
                            "health.get",
                            Scope::Machine,
                            from_json(parse_json("{}").unwrap())
                        )
                        .await,
                    Err(ycoding_client::Error::Unsent)
                ));
            })
            .await;
            let detection = failed.elapsed();
            let traffic = link.set(Condition::Clear);
            let restored = Instant::now();
            assert!(traffic.upstream > 0);
            assert_eq!(traffic.dropped, traffic.upstream + traffic.downstream);
            retired.set(result.is_ok());
            if retired.get() {
                let endpoint = Endpoint::explicit(
                    direct.origin().as_str(),
                    direct.password().map(str::to_owned),
                )
                .unwrap();
                let next = Client::connect(endpoint).await.unwrap();
                assert!(next.supports_tracks());
                let handshake = restored.elapsed();
                let mut events = next.subscribe_session(session).await.unwrap();
                expect_snapshot(&next, session, &["prior"]).await;
                let read = restored.elapsed();
                publish(session, 1, "restored").await;
                expect_message(&mut events, session, 1, "restored").await;
                let live = restored.elapsed();
                let start = Instant::now();
                health(&next).await;
                eprintln!(
                    "native_recovery_us detection={} handshake={} read={} live={} health_rpc={}",
                    detection.as_micros(),
                    handshake.as_micros(),
                    read.as_micros(),
                    live.as_micros(),
                    start.elapsed().as_micros()
                );
                assert!(live < Duration::from_secs(1));
                next.shutdown().await.unwrap();
            }
        }),
    )
    .await
    .expect("native link watchdog");
    health(&direct).await;
    if retired.get() {
        expect_snapshot(&direct, session, &["prior", "restored"]).await;
        quiesce(&feed, baseline).await;
    }
    direct.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    assert!(
        retired.get(),
        "silent local link retained the active request and live owner past the pong timeout"
    );
}

#[compio::test]
async fn abrupt_client_exit_releases_the_live_owner_and_preserves_the_server() {
    const SESSION: &str = "ses_abrupt_native";
    const PORT: &str = "YCODING_TEST_ABRUPT_PORT";
    if let Ok(port) = std::env::var(PORT) {
        let port = port.parse::<u16>().unwrap();
        timeout(WAIT, async {
            let endpoint =
                Endpoint::explicit(&format!("http://127.0.0.1:{port}"), Some("secret".into()))
                    .unwrap();
            let client = Client::connect(endpoint).await.unwrap();
            let mut events = client.subscribe_session(SESSION).await.unwrap();
            let payload = format!(
                r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"title":"before-exit"}}}}"#
            );
            client
                .call(
                    "session.rename",
                    Scope::Session(SESSION.into()),
                    from_json(parse_json(&payload).unwrap()),
                )
                .await
                .unwrap();
            receive(&mut events, "before-exit").await;
            std::process::exit(42);
        })
        .await
        .unwrap();
    }
    let _serial = SERIAL.lock().await;
    insert_session(SESSION, "/project", None).await;
    let feed = Feed::attach_with(
        &world().store,
        ycoding_core::event_feed::RETAINED_ITEMS,
        ycoding_core::event_feed::SUBSCRIBER_CAPACITY,
    );
    let (server, direct) = serve(&feed).await;
    let baseline = feed.subscribers();
    let port = server.address().port().to_string();
    let status = ycoding_core::exec::spawn_blocking(move || {
        child_output::status(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "abrupt_client_exit_releases_the_live_owner_and_preserves_the_server",
                ])
                .env(PORT, port),
            Some(WAIT * 2),
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(status.code(), Some(42));
    let drained = quiesce(&feed, baseline).await;
    eprintln!("native_abrupt_exit_retirement_us={}", drained.as_micros());
    health(&direct).await;
    direct.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn session_live_track_churn_releases_tasks_subscribers_and_budgets() {
    let _serial = SERIAL.lock().await;
    let session = "ses_track_churn";
    insert_session(session, "/project", None).await;
    let feed = Feed::attach(&world().store);
    let (server, client) = serve(&feed).await;
    health(&client).await;
    let baseline = feed.subscribers();

    // Warm up allocator and per-connection state before measuring memory.
    for round in 0..50 {
        let mut live = client.subscribe_session(session).await.unwrap();
        let marker = format!("warm-{round}");
        rename(session, &format!("evt_churn_warm_{round}"), &marker).await;
        receive(&mut live, &marker).await;
    }
    quiesce(&feed, baseline).await;
    let before = process::sample(std::process::id());

    let stop = Rc::new(Cell::new(false));
    let committed = Rc::new(Cell::new(0usize));
    let committer = compio::runtime::spawn({
        let (stop, committed) = (stop.clone(), committed.clone());
        async move {
            while !stop.get() {
                let index = committed.get();
                rename(session, &format!("evt_churn_bg_{index}"), "bg").await;
                committed.set(index + 1);
                sleep(Duration::from_millis(1)).await;
            }
        }
    });

    let cycles = std::env::var("YCODING_TRACK_CHURN_CYCLES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(2_000usize);
    let started = Instant::now();
    let mut peak = 0usize;
    for cycle in 0..cycles {
        let mut live = client
            .subscribe_session(session)
            .await
            .unwrap_or_else(|error| panic!("cycle {cycle}: subscribe failed: {error}"));
        if cycle % 100 == 99 {
            let marker = format!("probe-{cycle}");
            rename(session, &format!("evt_churn_probe_{cycle}"), &marker).await;
            receive(&mut live, &marker).await;
        }
        drop(live);
        peak = peak.max(feed.subscribers());
    }
    let churn = started.elapsed();
    stop.set(true);
    committer.await.unwrap();
    let drained = quiesce(&feed, baseline).await;
    let after = process::sample(std::process::id());

    // The connection, its request window and its event budgets survive the churn.
    health(&client).await;
    let mut live = client.subscribe_session(session).await.unwrap();
    rename(session, "evt_churn_after", "after-churn").await;
    receive(&mut live, "after-churn").await;
    drop(live);
    quiesce(&feed, baseline).await;

    let growth = after.resident_bytes.saturating_sub(before.resident_bytes);
    eprintln!(
        "track churn: {cycles} cycles in {churn:?} ({:?}/cycle), {} background commits, \
         peak feed subscribers {peak} (baseline {baseline}), drained to baseline in {drained:?}, \
         {before} -> {after} (+{growth} resident bytes)",
        churn / cycles as u32,
        committed.get(),
    );
    assert!(
        peak <= baseline + 64,
        "unsubscribed live tracks accumulated feed subscribers: peak {peak}"
    );
    assert!(
        growth < 32 * 1024 * 1024,
        "resident memory grew by {growth} bytes across {cycles} cycles"
    );

    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn session_live_track_commit_to_client_latency() {
    let _serial = SERIAL.lock().await;
    let session = "ses_track_latency";
    insert_session(session, "/project", None).await;
    let feed = Feed::attach(&world().store);
    let (server, client) = serve(&feed).await;
    let mut live = client.subscribe_session(session).await.unwrap();
    rename(session, "evt_latency_warm", "latency-warm").await;
    receive(&mut live, "latency-warm").await;

    const SAMPLES: usize = 500;
    let mut commit_to_client = Vec::with_capacity(SAMPLES);
    let mut acknowledged_to_client = Vec::with_capacity(SAMPLES);
    for index in 0..SAMPLES {
        let marker = format!("latency-{index}");
        let started = Instant::now();
        rename(session, &format!("evt_latency_{index}"), &marker).await;
        let acknowledged = Instant::now();
        receive(&mut live, &marker).await;
        let received = Instant::now();
        commit_to_client.push(received - started);
        acknowledged_to_client.push(received.saturating_duration_since(acknowledged));
    }
    commit_to_client.sort();
    acknowledged_to_client.sort();
    eprintln!(
        "commit-to-client latency over {SAMPLES} events: p50 {:?} p95 {:?} p99 {:?} max {:?}; \
         after commit acknowledgement: p50 {:?} p95 {:?} p99 {:?}",
        percentile(&commit_to_client, 50),
        percentile(&commit_to_client, 95),
        percentile(&commit_to_client, 99),
        commit_to_client[SAMPLES - 1],
        percentile(&acknowledged_to_client, 50),
        percentile(&acknowledged_to_client, 95),
        percentile(&acknowledged_to_client, 99),
    );
    assert!(
        percentile(&commit_to_client, 99) < Duration::from_millis(250),
        "p99 commit-to-client latency {:?}",
        percentile(&commit_to_client, 99)
    );

    drop(live);
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

/// A durable event committed after the snapshot watermark must reach the live track that the
/// client subscribed before it read the snapshot.
#[compio::test]
async fn session_live_track_hands_off_from_snapshot_watermark_without_gap() {
    let _serial = SERIAL.lock().await;
    let session = "ses_track_handoff";
    insert_session(session, "/project", None).await;
    let feed = Feed::attach(&world().store);
    let (server, client) = serve(&feed).await;

    // Each round sends one session.snapshot request and the test ends with health.get.
    const ROUNDS: usize = 100;
    const _: () = assert!(ROUNDS < limits::CLIENT_RATE as usize);
    let mut after_watermark = 0usize;
    for round in 0..ROUNDS {
        let mut live = client.subscribe_session(session).await.unwrap();
        // Race the snapshot read against a commit, as a busy Session does while a client opens it.
        let (marker, event) = (format!("handoff-{round}"), format!("evt_handoff_{round}"));
        let request = from_json(
            parse_json(&format!(
                r#"{{"params":{{"sessionID":"{session}"}},"query":{{}}}}"#
            ))
            .unwrap(),
        );
        let (snapshot, ()) = futures_util::join!(
            timeout(
                WAIT,
                client.call("session.snapshot", Scope::Session(session.into()), request),
            ),
            rename(session, &event, &marker),
        );
        let JsonValue::Object(snapshot) = to_json(snapshot.unwrap().unwrap()).unwrap() else {
            panic!("snapshot is not an object");
        };
        let data = match snapshot.get(&LosslessString::from("data")) {
            Some(JsonValue::Object(data)) => data.clone(),
            _ => snapshot,
        };
        let Some(JsonValue::Object(watermark)) = data.get(&LosslessString::from("watermark"))
        else {
            panic!("snapshot has no watermark");
        };
        // A Session without durable events has a watermark without a sequence.
        let watermark = match watermark.get(&LosslessString::from("seq")) {
            Some(JsonValue::Number(seq)) => *seq,
            None => 0.0,
            Some(_) => panic!("snapshot watermark sequence is not a number"),
        };
        let committed = latest_sequence(
            &world().store.snapshot().unwrap(),
            &LosslessString::from(session),
        )
        .unwrap();
        if committed as f64 > watermark {
            // The snapshot does not hold the event, so the live track must deliver it.
            after_watermark += 1;
            receive(&mut live, &marker).await;
        }
    }
    eprintln!("snapshot handoff: {after_watermark} of {ROUNDS} commits landed above the watermark");

    // The burst leaves the connection, its request window and its live tracks usable.
    health(&client).await;

    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}
