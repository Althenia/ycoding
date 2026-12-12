#[path = "support/process.rs"]
mod process;
mod support;

use maitake_sync::Mutex;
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

    // Each round sends one session.snapshot request and the test ends with health.get. The client
    // paces requests beyond the published client rate into the next rate window, so the burst
    // stays inside one window and the per-request timeout measures delivery, not pacing.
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
