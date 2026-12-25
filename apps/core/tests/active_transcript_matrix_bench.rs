use std::time::Instant;
use ycoding_core::{generation_activity, session::store::Service};
use ycoding_schema::{parse_json, session, session_message};
use ycoding_store::session::{Message, MessageTable, SessionTable, reserve_sequence};

#[path = "session_support/mod.rs"]
mod support;

const ROWS: usize = 128;
const SAMPLES: usize = 32;

fn report(label: &str, tokens_estimate: usize, sessions: usize, mut values: Vec<f64>) {
    values.sort_by(f64::total_cmp);
    println!(
        "matrix metric={label} estimated_tokens_per_session={tokens_estimate} sessions={sessions} samples={} p50_ms={:.3} p95_ms={:.3} max_ms={:.3}",
        values.len(),
        values[values.len() / 2],
        values[(values.len() * 95).div_ceil(100) - 1],
        values[values.len() - 1]
    );
    println!(
        "matrix_samples metric={label} estimated_tokens_per_session={tokens_estimate} sessions={sessions} values_ms={}",
        values
            .iter()
            .map(|value| format!("{value:.6}"))
            .collect::<Vec<_>>()
            .join(",")
    );
}

#[compio::test]
#[ignore = "manual active transcript matrix benchmark"]
async fn active_transcript_matrix() {
    for tokens in [32_768usize, 131_072, 262_144, 500_000] {
        let store = support::store();
        let row_bytes = (tokens * 4).div_ceil(ROWS);
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut text = String::with_capacity(row_bytes + 16);
        while text.len() < row_bytes {
            use std::fmt::Write;
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            write!(&mut text, "{state:016x}").unwrap();
        }
        text.truncate(row_bytes);
        let payload =
            parse_json(&format!(r#"{{"text":"{text}","time":{{"created":1}}}}"#)).unwrap();
        let activity = generation_activity::Service::new(0, 0);
        let service = Service::new(store.client());
        let mut ids = Vec::new();
        let mut seeded = 0;
        for count in [1usize, 16, 64, 128] {
            let setup = Instant::now();
            for index in seeded..count {
                let owner = format!("ses_matrix_{index:03}");
                let data = payload.clone();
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
            println!(
                "matrix_setup estimated_tokens_per_session={tokens} sessions={count} added_sessions={} elapsed_ms={:.3} actual_text_bytes_per_session={} row_count={ROWS} bytes_per_token_assumption=4",
                count - seeded,
                setup.elapsed().as_secs_f64() * 1000.0,
                row_bytes * ROWS
            );
            seeded = count;
            for id in &ids {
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
            let mut reads = Vec::new();
            for sample in 0..SAMPLES {
                let start = Instant::now();
                let page = service
                    .snapshot_staged_async(
                        &ids[(sample * count / SAMPLES).min(count - 1)],
                        100,
                        None,
                        &activity,
                    )
                    .await
                    .unwrap();
                assert_eq!(page.messages.len(), 100);
                reads.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            report("warm_switch", tokens, count, reads);
            let mut updates = Vec::new();
            let mut dirty = Vec::new();
            for sample in 0..SAMPLES {
                let index = (sample * count / SAMPLES).min(count - 1);
                let owner = format!("ses_matrix_{index:03}");
                let marker = format!("{count:08x}{sample:08x}");
                let revised_text = format!("{marker}{}", &text[16..]);
                let data = parse_json(&format!(
                    r#"{{"text":"{revised_text}","time":{{"created":1}}}}"#
                ))
                .unwrap();
                let start = Instant::now();
                store
                    .submit(move |tx| {
                        MessageTable::put(
                            tx,
                            &Message {
                                id: format!("msg_{owner}_{ROWS:03}").into(),
                                session_id: owner.as_str().into(),
                                type_: "synthetic".into(),
                                seq: ROWS as i64,
                                time_created: ROWS as i64,
                                time_updated: (ROWS + count * 100 + sample + 1) as i64,
                                data,
                            },
                        )
                    })
                    .unwrap()
                    .await
                    .unwrap();
                updates.push(start.elapsed().as_secs_f64() * 1000.0);
                let start = Instant::now();
                let page = service
                    .snapshot_staged_async(&ids[index], 100, None, &activity)
                    .await
                    .unwrap();
                dirty.push(start.elapsed().as_secs_f64() * 1000.0);
                assert_eq!(page.messages.len(), 100);
                assert!(
                    matches!(page.messages.last().map(AsRef::as_ref), Some(session_message::Info::Synthetic(row)) if row.text.as_str() == Some(revised_text.as_str()))
                );
            }
            report("update", tokens, count, updates);
            report("read_after_update", tokens, count, dirty);
            let metrics = store.client().storage_metrics().unwrap();
            println!(
                "matrix_storage estimated_tokens_per_session={tokens} sessions={count} physical_bytes={} logical_live_bytes={} index_bytes={} active_snapshots={} committed_writes={}",
                metrics.physical_bytes,
                metrics.logical_live_bytes,
                metrics.index_bytes,
                metrics.active_snapshots,
                metrics.committed_writes
            );
        }
        drop(service);
        store.shutdown().unwrap();
    }
}

#[compio::test]
#[ignore = "manual large tool output benchmark"]
async fn active_transcript_large_tool_output() {
    use ycoding_schema::{DomainEncode, stringify_json};
    let store = support::store();
    let mut state = 0x9182_7364_5546_3728u64;
    let mut text = String::with_capacity(2_000_000);
    while text.len() < 2_000_000 {
        use std::fmt::Write;
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        write!(&mut text, "{state:016x}").unwrap();
    }
    let tool = format!(
        r#"{{"agent":"build","model":{{"providerID":"test","id":"model"}},"content":[{{"type":"tool","id":"call_large","name":"read","time":{{"created":1}},"state":{{"status":"completed","input":{{}},"structured":{{}},"content":[{{"type":"text","text":"{text}"}}],"result":"{text}"}}}}],"time":{{"created":1}}}}"#
    );
    let data = parse_json(&tool).unwrap();
    store
        .submit(move |tx| {
            reserve_sequence(tx, &"ses_one".into(), 1)?;
            MessageTable::insert(
                tx,
                &Message {
                    id: "msg_large".into(),
                    session_id: "ses_one".into(),
                    type_: "assistant".into(),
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
    let id = session::Id::new("ses_one").unwrap();
    let mut values = Vec::new();
    let mut encoded_bytes = 0;
    for sample in 0..=SAMPLES {
        let start = Instant::now();
        let page = service
            .snapshot_staged_async(&id, 1, None, &activity)
            .await
            .unwrap();
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(page.messages.len(), 1);
        if sample == 0 {
            encoded_bytes = stringify_json(&page.messages[0].encode()).len();
        } else {
            values.push(elapsed);
        }
    }
    report("large_tool_output_warm_read", 0, 1, values);
    println!(
        "large_tool_output input_text_bytes={} duplicated_input_fields=2 encoded_message_json_bytes={encoded_bytes}",
        text.len()
    );
    drop(service);
    store.shutdown().unwrap();
}
