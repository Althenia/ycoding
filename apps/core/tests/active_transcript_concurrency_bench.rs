use std::{future::Future, time::Instant};
use ycoding_core::{generation_activity, session::store::Service};
use ycoding_schema::{parse_json, session};
use ycoding_store::session::{Message, MessageTable, SessionTable, reserve_sequence};

#[path = "session_support/mod.rs"]
mod support;

const SAMPLES: usize = 32;
const ROWS: usize = 128;

fn report(metric: &str, sessions: usize, mut values: Vec<f64>) {
    values.sort_by(f64::total_cmp);
    println!(
        "concurrency metric={metric} sessions={sessions} n={} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} max_ms={:.3} samples_ms={}",
        values.len(),
        values[values.len() / 2],
        values[(values.len() * 95).div_ceil(100) - 1],
        values[(values.len() * 99).div_ceil(100) - 1],
        values[values.len() - 1],
        values
            .iter()
            .map(|x| format!("{x:.6}"))
            .collect::<Vec<_>>()
            .join(",")
    );
}

#[compio::test]
#[ignore = "manual concurrent active transcript read/write benchmark"]
async fn active_transcript_concurrent_reads_during_large_write() {
    let store = support::store();
    let small = parse_json(&format!(
        r#"{{"text":"{}","time":{{"created":1}}}}"#,
        "small-data-".repeat(90)
    ))
    .unwrap();
    let mut ids = Vec::new();
    for index in 0..128 {
        let owner = format!("ses_concurrent_{index:03}");
        let data = small.clone();
        let session_name = owner.clone();
        store
            .submit(move |tx| {
                SessionTable::insert(tx, &support::record(&session_name))?;
                reserve_sequence(tx, &session_name.as_str().into(), ROWS as i64)?;
                for seq in 1..=ROWS {
                    MessageTable::insert(
                        tx,
                        &Message {
                            id: format!("msg_{session_name}_{seq:03}").into(),
                            session_id: session_name.as_str().into(),
                            type_: "synthetic".into(),
                            seq: seq as i64,
                            time_created: seq as i64,
                            time_updated: seq as i64,
                            data: data.clone(),
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        ids.push(session::Id::new(owner.as_str()).unwrap());
    }
    let mut text = String::with_capacity(2_000_000);
    let mut random = 0x1729_3456_789a_bcdeu64;
    while text.len() < 2_000_000 {
        use std::fmt::Write;
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        write!(&mut text, "{random:016x}").unwrap();
    }
    let data = parse_json(&format!(r#"{{"text":"{text}","time":{{"created":1}}}}"#)).unwrap();
    store
        .submit(move |tx| {
            reserve_sequence(tx, &"ses_one".into(), 1)?;
            MessageTable::insert(
                tx,
                &Message {
                    id: "msg_concurrent_large".into(),
                    session_id: "ses_one".into(),
                    type_: "synthetic".into(),
                    seq: 1,
                    time_created: 1,
                    time_updated: 1,
                    data,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    let service = Service::new(store.client());
    let activity = generation_activity::Service::new(0, 0);
    for count in [1usize, 16, 64, 128] {
        for id in &ids[..count] {
            assert_eq!(
                service
                    .snapshot_staged_async(id, 100, None, &activity)
                    .await
                    .unwrap()
                    .messages
                    .len(),
                100
            );
        }
        let mut read_times = Vec::new();
        let mut batches = Vec::new();
        let mut update_times = Vec::new();
        for sample in 0..SAMPLES {
            let marker = format!("{count:08x}{sample:08x}");
            let revised = format!("{marker}{}", &text[16..]);
            let data =
                parse_json(&format!(r#"{{"text":"{revised}","time":{{"created":1}}}}"#)).unwrap();
            let (entered_tx, entered_rx) = async_channel::bounded(1);
            let (polled_tx, polled_rx) = async_channel::bounded(count);
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let update_start = Instant::now();
            let receipt = store
                .submit(move |tx| {
                    MessageTable::put(
                        tx,
                        &Message {
                            id: "msg_concurrent_large".into(),
                            session_id: "ses_one".into(),
                            type_: "synthetic".into(),
                            seq: 1,
                            time_created: 1,
                            time_updated: (count * 100 + sample + 2) as i64,
                            data,
                        },
                    )?;
                    entered_tx.try_send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                })
                .unwrap();
            entered_rx.recv().await.unwrap();
            let started = Instant::now();
            let reads = ids[..count].iter().map(|id| {
                let tx = polled_tx.clone();
                let mut read = Box::pin(service.snapshot_staged_async(id, 100, None, &activity));
                async move {
                    let start = Instant::now();
                    let mut first = true;
                    let page = futures_util::future::poll_fn(|cx| {
                        if first {
                            tx.try_send(()).unwrap();
                            first = false;
                        }
                        read.as_mut().poll(cx)
                    })
                    .await
                    .unwrap();
                    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                    assert_eq!(page.messages.len(), 100);
                    elapsed
                }
            });
            let ((times, batch_ms), update_ms) = futures_util::future::join(
                async {
                    let (times, ()) =
                        futures_util::future::join(futures_util::future::join_all(reads), async {
                            for _ in 0..count {
                                polled_rx.recv().await.unwrap();
                            }
                            release_tx.send(()).unwrap();
                        })
                        .await;
                    (times, started.elapsed().as_secs_f64() * 1000.0)
                },
                async {
                    receipt.await.unwrap();
                    update_start.elapsed().as_secs_f64() * 1000.0
                },
            )
            .await;
            batches.push(batch_ms);
            read_times.extend(times);
            update_times.push(update_ms);
            let large = service
                .snapshot_staged_async(&session::Id::new("ses_one").unwrap(), 1, None, &activity)
                .await
                .unwrap();
            assert!(
                matches!(large.messages.first().map(AsRef::as_ref), Some(ycoding_schema::session_message::Info::Synthetic(row)) if row.text.as_str() == Some(revised.as_str()))
            );
        }
        report(
            "small_session_read_during_held_large_write",
            count,
            read_times,
        );
        report("read_batch", count, batches);
        report("large_write", count, update_times);
    }
    println!(
        "concurrency_fixture small_sessions=128 rows_per_small_session={ROWS} small_text_bytes={} large_text_bytes={} samples_per_cohort={SAMPLES} overlap=writer_transaction_held_until_each_read_is_polled",
        "small-data-".len() * 90,
        text.len()
    );
    drop(service);
    store.shutdown().unwrap();
}
