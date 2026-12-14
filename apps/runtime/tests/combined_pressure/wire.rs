use super::{ARCHIVE, PARENT, PULSE, checkpoint, now, support};
use futures_util::FutureExt;
use prost::{Message, Name};
use std::{
    io::Write,
    net::SocketAddr,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use support::{Client, session_scope, success, text, units};
use ycoding_core::{
    exec,
    session::history::SessionSnapshot,
    ycoding_schema::{
        DomainEncode, JsonValue, session,
        session_message::{Compaction, Info},
    },
};
use ycoding_moq::{PublishDoneCode, PublishDoneStatus, TrackEvent, TrackReceiver};
use ycoding_protocol::{
    connection::{Budgets, Decision, Outcome},
    decode_strict, limits, v5,
};
use ycoding_runtime::{Core, LocalAuth, standard};

const WINDOW: u64 = 4096;
const PULSES: usize = 16;

pub async fn open(address: SocketAddr) -> Client {
    open_window(address, WINDOW, false).await
}

async fn native_socket(address: SocketAddr) -> support::Socket {
    let response = exec::http_client_builder()
        .no_proxy()
        .redirect(cyper::redirect::Policy::none())
        .build()
        .unwrap()
        .get(format!("http://{address}/api/health"))
        .unwrap()
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    let JsonValue::Object(health) =
        ycoding_core::ycoding_schema::parse_json(&response.text().await.unwrap()).unwrap()
    else {
        panic!("invalid health document")
    };
    let Some(JsonValue::Object(moq)) = health.get(&"moq".into()) else {
        panic!("missing MoQ endpoint")
    };
    let Some(JsonValue::Number(port)) = moq.get(&"port".into()) else {
        panic!("missing MoQ port")
    };
    let Some(JsonValue::Array(pins)) = moq.get(&"certificateSha256".into()) else {
        panic!("missing certificate pins")
    };
    let [JsonValue::String(pin)] = pins.as_slice() else {
        panic!("expected one ephemeral certificate")
    };
    let pin = pin.as_str().unwrap();
    assert_eq!(pin.len(), 64);
    let digest = std::array::from_fn(|i| u8::from_str_radix(&pin[i * 2..i * 2 + 2], 16).unwrap());
    let url = format!("https://{}:{port}{}", address.ip(), ycoding_moq::LOCAL_PATH)
        .parse()
        .unwrap();
    let carrier =
        ycoding_moq::dial_webtransport(url, vec![digest], None, limits::SERVER_FRAME_BYTES)
            .await
            .unwrap();
    support::Socket { carrier }
}

async fn open_window(address: SocketAddr, window: u64, native: bool) -> Client {
    let budgets = Budgets {
        event_window_bytes: window,
        ..Budgets::default()
    };
    let client = if native {
        Client::from_socket(native_socket(address).await, budgets).await
    } else {
        Client::open_with(address, &[], budgets).await.unwrap()
    };
    assert!(client.established);
    let (connection, track, _) = client.connection.event_delivery_limits();
    assert_eq!(connection, window);
    assert_eq!(
        track,
        window.min(Budgets::default().track_event_window_bytes)
    );
    client
}

async fn small_reads_and_cancel(client: &mut Client, session: &str) {
    let id = client.send("health.get", support::machine(), vec![]).await;
    let cancelled = client.connection.cancel_request(&id, client.now()).unwrap();
    assert!(
        matches!(cancelled.as_slice(), [Decision::Settled {request_id, outcome: Outcome::Unknown}] if request_id == &id)
    );
    client.pump().await;
    let request = v5::SessionGetRequest {
        params: v5::SessionGetRequestParams {
            session_id: text(session),
        },
    };
    let result: v5::SessionGetResult = success(
        client
            .call(
                "session.get",
                session_scope(session),
                request.encode_to_vec(),
            )
            .await,
    );
    assert_eq!(units(&result.data.id), session);
    let health: v5::HealthGetResult =
        success(client.call("health.get", support::machine(), vec![]).await);
    assert!(health.data.healthy);
}

async fn replay(client: &Client, session: &str) -> TrackReceiver {
    let mut receiver = client
        .socket
        .carrier
        .subscribe_receipted_track(format!("session/{session}/log/replay"))
        .unwrap();
    receiver.take_accepted().unwrap().await.unwrap();
    receiver
}

async fn next_track_event(client: &mut Client, receiver: &mut TrackReceiver) -> Option<TrackEvent> {
    let mut receive = std::pin::pin!(receiver.recv().fuse());
    loop {
        futures_util::select_biased! {
            event = receive => return event,
            () = client.step().fuse() => {},
        }
        assert!(client.close.is_none());
    }
}

async fn receive_record(
    client: &mut Client,
    receiver: &mut TrackReceiver,
    session: &str,
    ordinal: u64,
) -> (v5::EventRecord, u64) {
    let Some(TrackEvent::Frame {
        subgroup: 0,
        payload,
    }) = next_track_event(client, receiver).await
    else {
        panic!("expected reliable replay ordinal {ordinal}")
    };
    let frame = decode_strict::<v5::Frame>(&payload).unwrap();
    assert_eq!(frame.connection_epoch.as_ref(), Some(&client.epoch));
    assert_eq!(frame.delivery_ordinal, Some(ordinal));
    let Some(v5::frame::Body::EventBatch(mut batch)) = frame.body else {
        panic!("expected replay batch")
    };
    assert_eq!(
        batch.subscription_id,
        format!("delivery:{}", receiver.receipt_id().unwrap())
    );
    assert_eq!(batch.source_epoch, client.source_epoch);
    assert_eq!(batch.scope, session_scope(session));
    assert_eq!(batch.events.len(), 1);
    let bytes = payload.len() as u64;
    client
        .connection
        .admit_dynamic_event(&batch.subscription_id, ordinal, bytes)
        .unwrap();
    (batch.events.pop().unwrap(), bytes)
}

#[compio::test]
async fn withheld_credit_keeps_late_replay_and_control_moving() {
    replay_pressure("ses_pressure_replay", false).await;
}

#[compio::test]
async fn native_withheld_credit_keeps_late_replay_and_control_moving() {
    replay_pressure("ses_pressure_native", true).await;
}

async fn replay_pressure(session: &'static str, native: bool) {
    support::insert_session(session, "/project", None).await;
    let text = "r".repeat(super::TOOL_BYTES);
    let event = checkpoint::event(
        session,
        "session.synthetic.1",
        now(),
        &format!(r#","text":"{text}""#),
    );
    support::world()
        .store
        .submit(move |tx| {
            ycoding_core::ycoding_store::session::append(tx, &event, None)?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let mut settings = support::services(LocalAuth::disabled(), true);
    settings.budgets.delivery_timeout_ms = 5000;
    let server = support::start(settings, standard().unwrap()).await;
    for window in [4096, 16384, 65536, limits::EVENT_WINDOW_BYTES] {
        let mut client = exec::timeout(
            Duration::from_secs(5),
            open_window(server.address(), window, native),
        )
        .await
        .unwrap();
        let start = Instant::now();
        let transfer = async {
            let mut stalled = Vec::new();
            let mut parked = 0;
            let mut event_id = None;
            let loads: &[u64] = match window {
                4096 => &[1, 1],
                16384 => &[1; 4],
                65536 => &[1; 6],
                _ => &[3, 3, 3, 1, 1],
            };
            for &count in loads {
                let mut slow = replay(&client, session).await;
                for ordinal in 1..=count {
                    let (piece, bytes) =
                        receive_record(&mut client, &mut slow, session, ordinal).await;
                    assert_eq!(piece.event.type_name, v5::TrackEventFragment::full_name());
                    assert_eq!(
                        event_id.get_or_insert_with(|| piece.event_id.clone()),
                        &piece.event_id
                    );
                    parked += bytes;
                }
                stalled.push(slow);
            }
            assert!(parked >= window * 2 / 3 && parked <= window);
            let event_id = event_id.unwrap();
            let mut healthy = replay(&client, session).await;
            assert!(
                stalled
                    .iter()
                    .all(|rx| rx.receipt_id() != healthy.receipt_id())
            );
            let id = format!("delivery:{}", healthy.receipt_id().unwrap());
            small_reads_and_cancel(&mut client, session).await;
            let control = start.elapsed();
            eprintln!(
                "native={native} window={window} stalled={} parked={parked} control_cancel_us={}",
                stalled.len(),
                control.as_micros()
            );
            assert!(control < Duration::from_secs(1));
            let mut assembled = Vec::new();
            let mut ordinal = 0;
            let mut complete = false;
            loop {
                ordinal += 1;
                let (record, bytes) =
                    receive_record(&mut client, &mut healthy, session, ordinal).await;
                assert!(parked + bytes <= window);
                if !complete {
                    assert_eq!(record.event_id, event_id);
                    assert_eq!(record.event.type_name, v5::TrackEventFragment::full_name());
                    assert!(record.durable.is_none());
                    let piece =
                        decode_strict::<v5::TrackEventFragment>(&record.event.payload).unwrap();
                    assert_eq!(piece.offset as usize, assembled.len());
                    assert!(
                        !piece.data.is_empty()
                            && piece.data.len() <= limits::BULK_PIECE_BYTES as usize
                    );
                    assembled.extend_from_slice(&piece.data);
                    assert!(assembled.len() <= piece.total_bytes as usize);
                    if assembled.len() == piece.total_bytes as usize {
                        let event = decode_strict::<v5::EventRecord>(&assembled).unwrap();
                        assert_eq!(event.event_id, event_id);
                        assert_eq!(event.durable.unwrap().sequence, 0);
                        let Some(v5::session_log_item::Kind::Value25(item)) =
                            decode_strict::<v5::SessionLogItem>(&event.event.payload)
                                .unwrap()
                                .kind
                        else {
                            panic!("missing synthetic replay")
                        };
                        assert_eq!(units(&item.data.text), text);
                        complete = true;
                    }
                } else {
                    assert!(matches!(
                        decode_strict::<v5::SessionLogItem>(&record.event.payload)
                            .unwrap()
                            .kind,
                        Some(v5::session_log_item::Kind::Value52(_))
                    ));
                }
                client
                    .connection
                    .consume_dynamic_events(&id, ordinal, bytes, client.now())
                    .unwrap();
                client.pump().await;
                if record.durable.is_some() {
                    break;
                }
            }
            assert!(matches!(
                next_track_event(&mut client, &mut healthy).await,
                Some(TrackEvent::Done {
                    code: PublishDoneStatus::Known(PublishDoneCode::TrackEnded),
                    ..
                })
            ));
            eprintln!(
                "native={native} window={window} parked={parked} control_cancel_us={} replay_us={} frames={ordinal}",
                control.as_micros(),
                start.elapsed().as_micros()
            );
            for slow in stalled {
                let id = format!("delivery:{}", slow.receipt_id().unwrap());
                slow.unsubscribe();
                client.connection.retire_dynamic_events(&id).unwrap();
            }
        };
        exec::timeout(Duration::from_secs(3), transfer)
            .await
            .unwrap_or_else(|_| {
                panic!("{window} byte window: late replay or control waited for slow credit/expiry")
            });
        small_reads_and_cancel(&mut client, session).await;
    }
    let mut tiny = open_window(server.address(), 64, native).await;
    let mut rejected = replay(&tiny, session).await;
    assert!(matches!(
        exec::timeout(Duration::from_secs(1), rejected.recv())
            .await
            .unwrap(),
        Some(TrackEvent::Done {
            code: PublishDoneStatus::Known(PublishDoneCode::InternalError),
            ..
        })
    ));
    small_reads_and_cancel(&mut tiny, session).await;
    drop(tiny);
    server.shutdown().await.unwrap();
}

pub async fn snapshot(client: &mut Client, name: &str) -> v5::SessionProjection {
    let request = v5::SessionSnapshotRequest {
        params: v5::SessionSnapshotRequestParams {
            session_id: text(name),
        },
        query: v5::SessionSnapshotQuery {
            limit: Some(6),
            ..Default::default()
        },
    };
    let result: v5::SessionSnapshotResult = success(
        client
            .call(
                "session.snapshot",
                session_scope(name),
                request.encode_to_vec(),
            )
            .await,
    );
    assert_eq!(units(&result.data.session.id), name);
    assert!(result.data.messages.items.len() <= 6);
    result.data
}

pub async fn checkpoint(
    client: &mut Client,
    expected: &SessionSnapshot,
) -> v5::SessionProjectionMessages {
    use v5::session_message_info::Kind;
    let page = snapshot(client, ARCHIVE).await;
    assert_eq!(
        page.watermark.seq,
        expected.watermark.map(|value| value as u64)
    );
    assert!(page.before.is_none());
    let [
        Info::Synthetic(summary),
        Info::Compaction(Compaction::Completed(done)),
        Info::User(tail),
    ] = expected.messages.as_slice()
    else {
        panic!("unexpected Core checkpoint")
    };
    let [first, second, third] = page.messages.items.as_slice() else {
        panic!("wire checkpoint must contain three rows")
    };
    let (Some(Kind::Value4(marker)), Some(Kind::Value9(job)), Some(Kind::Value3(user))) =
        (&first.kind, &second.kind, &third.kind)
    else {
        panic!("wire checkpoint order or kind changed")
    };
    let Some(v5::session_message_compaction::Kind::Value3(result)) = &job.kind else {
        panic!("compaction not completed")
    };
    let Some(v5::session_message_compaction_value3::Kind::Value2(completed)) = &result.kind else {
        panic!("expected current compaction metadata")
    };
    for (wire_id, message) in [&marker.id, &completed.id, &user.id]
        .into_iter()
        .zip(&expected.messages)
    {
        assert_eq!(units(wire_id), message.id().as_lossless().as_str().unwrap());
    }
    assert_eq!(units(&marker.text), summary.text.as_str().unwrap());
    assert_eq!(
        units(marker.description.as_ref().unwrap()),
        "Compaction checkpoint"
    );
    assert_eq!(
        done.job_id.encode(),
        JsonValue::String(units(&completed.job_id).into())
    );
    assert_eq!(
        (completed.trigger, completed.status, completed.revision),
        (4, 1, 1)
    );
    assert_eq!(
        units(&completed.boundary.message_id),
        done.boundary.message_id.as_lossless().as_str().unwrap()
    );
    assert_eq!(completed.boundary.seq, done.boundary.seq.get() as u64);
    assert_eq!(
        completed.metrics,
        v5::SessionCompactionMetrics {
            excluded_messages: 3,
            excluded_parts: 0,
            input_tokens: 1000,
            retained_tokens: 100
        }
    );
    assert_eq!(units(&user.text), tail.text.as_str().unwrap());
    page.messages
}

pub async fn team(client: &mut Client, children: &[session::Id], active: u64) {
    let request = v5::SessionSubagentListRequest {
        params: v5::SessionSubagentListRequestParams {
            parent_id: text(PARENT),
        },
        query: Default::default(),
    };
    let result: v5::SessionSubagentListResult = success(
        client
            .call(
                "session.subagent.list",
                session_scope(PARENT),
                request.encode_to_vec(),
            )
            .await,
    );
    assert_eq!(result.data.summary.active, active);
    assert_eq!(result.data.data.items.len(), children.len());
    for id in children {
        let task = result
            .data
            .data
            .items
            .iter()
            .find(|task| units(&task.session_id) == id.as_lossless().as_str().unwrap())
            .unwrap();
        assert_eq!(units(&task.parent_id), PARENT);
        if active > 0 {
            assert_eq!(units(&task.progress.as_ref().unwrap().text), "streaming");
        }
    }
}

pub async fn pulse(core: &Core, client: &mut Client) {
    let mut track = client
        .socket
        .carrier
        .subscribe_receipted_track(format!("session/{PULSE}/live"))
        .unwrap();
    track.take_accepted().unwrap().await.unwrap();
    checkpoint::publish(
        &core.sessions,
        PULSE,
        "session.synthetic.1",
        now(),
        r#","text":"soak""#,
    )
    .await;
    let Some(TrackEvent::Frame {
        subgroup: 0,
        payload,
    }) = next_track_event(client, &mut track).await
    else {
        panic!("missing durable pulse")
    };
    let frame = decode_strict::<v5::Frame>(&payload).unwrap();
    let Some(v5::frame::Body::EventBatch(batch)) = frame.body else {
        panic!("missing pulse batch")
    };
    assert_eq!(batch.scope, session_scope(PULSE));
    assert!(batch.events[0].durable.is_some());
    client
        .connection
        .consume_dynamic_events(
            &batch.subscription_id,
            frame.delivery_ordinal.unwrap(),
            payload.len() as u64,
            client.now(),
        )
        .unwrap();
    track.unsubscribe();
    client.pump().await;
}

pub async fn tracks(core: &Core, mut client: Client, ready: futures_channel::oneshot::Sender<()>) {
    let mut slow = client
        .socket
        .carrier
        .subscribe_receipted_track(format!("session/{ARCHIVE}/live"))
        .unwrap();
    let mut healthy = client
        .socket
        .carrier
        .subscribe_receipted_track(format!("session/{PULSE}/live"))
        .unwrap();
    for receiver in [&mut slow, &mut healthy] {
        receiver.take_accepted().unwrap().await.unwrap();
    }
    let start = Instant::now();
    checkpoint::publish(
        &core.sessions,
        ARCHIVE,
        "session.synthetic.1",
        now(),
        &format!(r#","text":"parked {}""#, "s".repeat(WINDOW as usize)),
    )
    .await;
    let Some(TrackEvent::Frame {
        subgroup: 0,
        payload,
    }) = next_track_event(&mut client, &mut slow).await
    else {
        panic!("slow track missing initial frame")
    };
    let first = decode_strict::<v5::Frame>(&payload).unwrap();
    assert_eq!(first.delivery_ordinal, Some(1));
    let Some(v5::frame::Body::EventBatch(first)) = first.body else {
        panic!("missing initial batch")
    };
    assert!(first.subscription_id.starts_with("delivery:"));
    assert_eq!(
        first.events[0].event.type_name,
        v5::TrackEventFragment::full_name()
    );
    let mut parked = payload.len() as u64;
    client
        .connection
        .admit_dynamic_event(&first.subscription_id, 1, parked)
        .unwrap();
    let mut captures = Vec::new();
    let mut ready = Some(ready);
    for sequence in 0..PULSES {
        if sequence == PULSES / 2 {
            assert!(captures.len() > WINDOW as usize);
            small_reads_and_cancel(&mut client, PULSE).await;
            eprintln!(
                "uncredited={parked} healthy_control_cancel_us={}",
                start.elapsed().as_micros()
            );
            assert!(
                start.elapsed() < Duration::from_millis(1500),
                "healthy pulses waited for slow expiry"
            );
            ready.take().unwrap().send(()).unwrap();
            let mut ordinal = 1;
            exec::timeout(Duration::from_secs(10), async {
                loop {
                    match next_track_event(&mut client, &mut slow).await.unwrap() {
                        TrackEvent::Frame {
                            subgroup: 0,
                            payload,
                        } => {
                            ordinal += 1;
                            let frame = decode_strict::<v5::Frame>(&payload).unwrap();
                            assert_eq!(frame.delivery_ordinal, Some(ordinal));
                            client
                                .connection
                                .admit_dynamic_event(
                                    &first.subscription_id,
                                    ordinal,
                                    payload.len() as u64,
                                )
                                .unwrap();
                            parked += payload.len() as u64;
                            assert!(parked <= WINDOW, "uncredited delivery of {parked} bytes");
                        }
                        TrackEvent::SubgroupReset { subgroup: 0, .. } => {}
                        TrackEvent::Done {
                            code: PublishDoneStatus::Known(PublishDoneCode::TooFarBehind),
                            ..
                        } => break,
                        event => panic!("unexpected slow track event: {event:?}"),
                    }
                }
            })
            .await
            .expect("uncredited track did not end");
            assert!(start.elapsed() >= Duration::from_secs(2));
            client
                .connection
                .retire_dynamic_events(&first.subscription_id)
                .unwrap();
            eprintln!("negotiated={WINDOW} uncredited={parked} frames={ordinal} end=TooFarBehind");
        }
        checkpoint::publish(
            &core.sessions,
            PULSE,
            "session.synthetic.1",
            now(),
            &format!(
                r#","text":"pulse-{sequence} {}","description":"Pressure pulse {sequence}""#,
                "p".repeat(640)
            ),
        )
        .await;
        let event = next_track_event(&mut client, &mut healthy).await;
        let Some(TrackEvent::Frame {
            subgroup: 0,
            payload,
        }) = event
        else {
            panic!("healthy delivery interrupted at {sequence}: {event:?}")
        };
        let frame = decode_strict::<v5::Frame>(&payload).unwrap();
        let Some(v5::frame::Body::EventBatch(batch)) = frame.body else {
            panic!("expected pulse batch")
        };
        assert_eq!(batch.scope, session_scope(PULSE));
        assert!(batch.subscription_id.starts_with("delivery:"));
        assert_ne!(first.subscription_id, batch.subscription_id);
        assert_eq!(batch.events.len(), 1);
        assert_eq!(
            batch.events[0].durable.as_ref().unwrap().sequence,
            sequence as u64
        );
        assert_eq!(frame.delivery_ordinal, Some(sequence as u64 + 1));
        client
            .connection
            .consume_dynamic_events(
                &batch.subscription_id,
                frame.delivery_ordinal.unwrap(),
                payload.len() as u64,
                client.now(),
            )
            .unwrap();
        client.pump().await;
        captures.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        captures.extend_from_slice(&payload);
    }
    let health: v5::HealthGetResult =
        success(client.call("health.get", support::machine(), vec![]).await);
    assert!(health.data.healthy);
    exec::spawn_blocking(move || {
        let mut child = Command::new("bun")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/combined_pressure/projection.ts"
            ))
            .arg(PULSES.to_string())
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&captures).unwrap();
        assert!(child.wait().unwrap().success());
    })
    .await
    .unwrap();
}

pub async fn reads(address: SocketAddr, children: &[session::Id]) {
    let mut client = open(address).await;
    let mut samples = Vec::new();
    let mut last = None;
    for i in 0..24 {
        if i == 12 {
            drop(client);
            client = open(address).await;
        }
        let start = Instant::now();
        let page = snapshot(&mut client, ARCHIVE).await;
        samples.push(start.elapsed().as_micros());
        assert!(page.watermark.seq >= last);
        last = page.watermark.seq;
        if i % 4 == 0 {
            team(&mut client, children, 2).await;
        }
    }
    samples.sort_unstable();
    eprintln!(
        "snapshot_us n={} p50={} p95={} max={}",
        samples.len(),
        samples[12],
        samples[22],
        samples[23]
    );
    assert!(samples[23] < 5_000_000);
}
