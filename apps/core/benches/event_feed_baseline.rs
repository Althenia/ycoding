use std::{
    sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_core::event_feed::{
    Data, Ephemeral, Feed, Overflow, ResumeError, Scope, Subscriber, ephemeral,
};
use ycoding_schema::{JsonValue, session};
use ycoding_store::{Metadata, Options, Store, native, session as tables};

const SAMPLES: usize = 30;
const EVENTS: usize = 1_000;

fn store() -> Store {
    Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([19; 16], 1),
    )
    .unwrap()
}

fn event(id: &session::Id) -> Ephemeral {
    Ephemeral {
        id: "evt_synthetic".into(),
        created: 0,
        session: Some(id.clone()),
        location: None,
        metadata: None,
        data: Data::SessionCompactionDelta(Box::new(ephemeral::CompactionFragment {
            session_id: id.clone(),
            text: "x".repeat(64).into(),
        })),
    }
}

fn drain(subscriber: &Subscriber) -> usize {
    let mut count = 0;
    while subscriber.next().unwrap().is_some() {
        count += 1;
    }
    count
}

fn report(label: &str, mut samples: Vec<f64>) {
    samples.sort_by(f64::total_cmp);
    println!(
        "{label}: n={} median={:.3} p95={:.3} max={:.3}",
        samples.len(),
        samples[samples.len() / 2],
        samples[(samples.len() * 95).div_ceil(100) - 1],
        samples[samples.len() - 1]
    );
}

fn rss_kib() -> usize {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn feed_baseline() {
    let store = store();
    let feed = Feed::attach(&store.client());
    let id = session::Id::new("ses_benchmark").unwrap();
    let sample = event(&id);
    println!(
        "feed: samples={SAMPLES}, events_per_sample={EVENTS}, 64-byte synthetic text, release test harness"
    );

    let idle_start = Instant::now();
    std::thread::sleep(Duration::from_millis(200));
    println!(
        "idle_wall_ms={:.3} idle_rss_kib={}",
        idle_start.elapsed().as_secs_f64() * 1000.0,
        rss_kib()
    );

    for count in [0, 1, 16, 64] {
        let wakes = Arc::new(AtomicUsize::new(0));
        let subscribers = (0..count)
            .map(|_| {
                let wakes = wakes.clone();
                feed.subscribe(Scope::Session(id.clone()), None, move || {
                    wakes.fetch_add(1, Ordering::Relaxed);
                })
                .unwrap()
            })
            .collect::<Vec<_>>();
        for _ in 0..3 {
            for _ in 0..EVENTS {
                feed.publish(sample.clone());
            }
            for subscriber in &subscribers {
                assert_eq!(drain(subscriber), EVENTS);
            }
        }
        let mut times = Vec::new();
        wakes.store(0, Ordering::Relaxed);
        for _ in 0..SAMPLES {
            let wakes_before = wakes.load(Ordering::Relaxed);
            let start = Instant::now();
            for _ in 0..EVENTS {
                feed.publish(sample.clone());
            }
            times.push(start.elapsed().as_secs_f64() * 1_000_000_000.0 / EVENTS as f64);
            let batch_wakes = wakes.load(Ordering::Relaxed) - wakes_before;
            assert!((count..=count * EVENTS).contains(&batch_wakes));
            for subscriber in &subscribers {
                assert_eq!(drain(subscriber), EVENTS);
            }
        }
        report(&format!("publish_fanout_{count}_ns_per_event"), times);
        println!(
            "fanout_{count}_wakes={} minimum={} maximum={}",
            wakes.load(Ordering::Relaxed),
            count * SAMPLES,
            count * EVENTS * SAMPLES,
        );
    }

    let slow_feed = Feed::attach(&store.client());
    let slow = slow_feed.subscribe(Scope::Global, None, || {}).unwrap();
    let rss_before = rss_kib();
    let mut slow_sample = sample.clone();
    slow_sample.data = Data::ConfigUpdated(Box::new(ycoding_schema::config::Empty));
    for _ in 0..4_096 {
        slow_feed.publish(slow_sample.clone());
    }
    let rss_full = rss_kib();
    slow_feed.publish(slow_sample);
    assert_eq!(slow.next().unwrap_err(), Overflow { capacity: 4_096 });
    assert_eq!(slow_feed.subscribers(), 0);
    println!(
        "slow_subscriber: queued=4096 overflow_at=4097 rss_before_kib={rss_before} rss_full_kib={rss_full}; RSS is process-wide, not queue allocation"
    );
    assert!(matches!(
        slow_feed.subscribe(Scope::Global, Some(0), || {}),
        Err(ResumeError::Gap { .. })
    ));
    let after = slow_feed.watermark() - 1_000;
    let mut replay_times = Vec::new();
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let replay = slow_feed
            .subscribe(Scope::Global, Some(after), || {})
            .unwrap();
        assert_eq!(drain(&replay), 1_000);
        replay_times.push(start.elapsed().as_secs_f64() * 1_000_000.0);
    }
    report("reconnect_replay_1000_total_us", replay_times);

    let concurrent = Feed::attach_with(&store.client(), 4_096, 8_000);
    let observer = concurrent.subscribe(Scope::Global, None, || {}).unwrap();
    let mut concurrent_times = Vec::new();
    for _ in 0..SAMPLES {
        let barrier = Arc::new(Barrier::new(5));
        let start = Instant::now();
        std::thread::scope(|scope| {
            for worker in 0..4 {
                let barrier = barrier.clone();
                let feed = concurrent.clone();
                scope.spawn(move || {
                    let id = session::Id::new(format!("ses_worker_{worker}")).unwrap();
                    let item = event(&id);
                    barrier.wait();
                    for _ in 0..1_000 {
                        feed.publish(item.clone());
                    }
                });
            }
            barrier.wait();
        });
        concurrent_times.push(start.elapsed().as_secs_f64() * 1_000_000_000.0 / 4_000.0);
        assert_eq!(drain(&observer), 4_000);
    }
    report(
        "concurrent_4_producers_4000_ns_per_event_including_thread_start",
        concurrent_times,
    );

    let durable_feed = Feed::attach(&store.client());
    let durable_sub = durable_feed.subscribe(Scope::Global, None, || {}).unwrap();
    let mut durable_times = Vec::new();
    for batch in 0..SAMPLES {
        let start = Instant::now();
        store
            .client()
            .submit(move |tx| {
                for item in 0..32 {
                    tables::append(
                        tx,
                        &tables::NewEvent {
                            id: format!("evt_bench_{batch}_{item}").into(),
                            aggregate_id: "ses_durable_bench".into(),
                            created: 0,
                            type_: "synthetic.bench.1".into(),
                            data: JsonValue::String("x".repeat(64).into()),
                        },
                        None,
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        durable_times.push(start.elapsed().as_secs_f64() * 1_000_000.0 / 32.0);
        assert_eq!(drain(&durable_sub), 32);
    }
    report(
        "durable_append_32_per_transaction_us_per_event",
        durable_times,
    );
    store.shutdown().unwrap();
}

#[test]
fn tokio_primitives_baseline() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (mpsc_tx, mut mpsc_rx) = tokio::sync::mpsc::channel(1);
        let (broadcast_tx, mut broadcast_rx) = tokio::sync::broadcast::channel(1);
        let (watch_tx, mut watch_rx) = tokio::sync::watch::channel(0usize);
        let notify = tokio::sync::Notify::new();
        for kind in ["mpsc", "broadcast", "watch", "notify"] {
            let mut times = Vec::new();
            for sample in 0..SAMPLES + 3 {
                let start = Instant::now();
                for value in 0..EVENTS {
                    match kind {
                        "mpsc" => {
                            mpsc_tx.try_send(value).unwrap();
                            assert_eq!(mpsc_rx.try_recv().unwrap(), value);
                        }
                        "broadcast" => {
                            broadcast_tx.send(value).unwrap();
                            assert_eq!(broadcast_rx.try_recv().unwrap(), value);
                        }
                        "watch" => {
                            watch_tx.send_replace(value);
                            assert_eq!(*watch_rx.borrow_and_update(), value);
                        }
                        "notify" => {
                            notify.notify_one();
                            notify.notified().await;
                        }
                        _ => unreachable!(),
                    }
                }
                let elapsed = start.elapsed().as_secs_f64() * 1_000_000_000.0 / EVENTS as f64;
                if sample >= 3 {
                    times.push(elapsed);
                }
            }
            report(&format!("tokio_{kind}_same_task_send_receive_ns"), times);
        }
    });
}

#[test]
fn event_feed_targets() {
    let store = store();
    let feed = Feed::attach(&store.client());
    let id = session::Id::new("ses_target_benchmark").unwrap();
    let item = event(&id);
    let subscriber = feed.subscribe(Scope::Global, None, || {}).unwrap();
    let mut dispatch = Vec::with_capacity(10_000);
    let start = Instant::now();
    for _ in 0..10_000 {
        let at = Instant::now();
        feed.publish(item.clone());
        assert!(subscriber.next().unwrap().is_some());
        dispatch.push(at.elapsed().as_secs_f64() * 1_000_000.0);
    }
    let throughput = 10_000.0 / start.elapsed().as_secs_f64();
    report("dispatch_publish_to_next_us", dispatch.clone());
    dispatch.sort_by(f64::total_cmp);
    let dispatch_p99 = dispatch[9_899];

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let wake_times = runtime.block_on(async {
        let signal = Arc::new(tokio::sync::Notify::new());
        let notify = signal.clone();
        let feed = Feed::attach(&store.client());
        let subscriber = feed
            .subscribe(Scope::Global, None, move || notify.notify_one())
            .unwrap();
        let (times, mut received) = tokio::sync::mpsc::channel(1);
        let (ack, mut acknowledged) = tokio::sync::mpsc::channel(1);
        let task = tokio::spawn(async move {
            let mut elapsed = Vec::with_capacity(1_000);
            for _ in 0..1_000 {
                signal.notified().await;
                let started: Instant = received.recv().await.unwrap();
                assert!(subscriber.next().unwrap().is_some());
                elapsed.push(started.elapsed().as_secs_f64() * 1_000.0);
                ack.send(()).await.unwrap();
            }
            elapsed
        });
        for _ in 0..1_000 {
            times.send(Instant::now()).await.unwrap();
            feed.publish(item.clone());
            acknowledged.recv().await.unwrap();
        }
        let mut elapsed = task.await.unwrap();
        elapsed.sort_by(f64::total_cmp);
        elapsed
    });
    let wake_p99 = wake_times[989];
    report("cross_task_wake_ms", wake_times);

    let slow_feed = Feed::attach(&store.client());
    let _slow = slow_feed.subscribe(Scope::Global, None, || {}).unwrap();
    let rss_before = rss_kib();
    for _ in 0..100_000 {
        slow_feed.publish(item.clone());
    }
    let rss_after = rss_kib();
    let growth_kib = rss_after.saturating_sub(rss_before);
    println!(
        "targets: dispatch_p99_us < 100, cross_task_wake_p99_ms < 1, events_per_second > 100000, slow_consumer_rss_growth_kib < 65536"
    );
    println!(
        "measured: dispatch_p99_us={dispatch_p99:.3}, cross_task_wake_p99_ms={wake_p99:.3}, events_per_second={throughput:.0}, slow_consumer_rss_before_kib={rss_before}, slow_consumer_rss_after_kib={rss_after}, slow_consumer_rss_growth_kib={growth_kib}"
    );
    assert!(dispatch_p99 < 100.0);
    assert!(wake_p99 < 1.0);
    assert!(throughput > 100_000.0);
    assert!(growth_kib < 65_536);
}
