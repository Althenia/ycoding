use super::{ARCHIVE, PARENT, PULSE, checkpoint, now, support};
use prost::Message;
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
use ycoding_moq::{PublishDoneCode, PublishDoneStatus, TrackEvent};
use ycoding_protocol::{connection::Budgets, decode_strict, v5};
use ycoding_runtime::Core;

const WINDOW: u64 = 4096;
const PULSES: usize = 16;

pub async fn open(address: SocketAddr) -> Client {
    let client = Client::open_with(
        address,
        &[],
        Budgets {
            event_window_bytes: WINDOW,
            credit_bytes: 1,
            ..Budgets::default()
        },
    )
    .await
    .unwrap();
    assert!(client.established);
    let (connection, track, _) = client.connection.event_delivery_limits();
    assert_eq!((connection, track), (WINDOW, WINDOW));
    client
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
    checkpoint::publish(
        &core.sessions,
        ARCHIVE,
        "session.synthetic.1",
        now(),
        r#","text":"parked""#,
    )
    .await;
    let Some(TrackEvent::Frame {
        subgroup: 0,
        payload,
    }) = slow.recv().await
    else {
        panic!("slow track missing initial frame")
    };
    let first = decode_strict::<v5::Frame>(&payload).unwrap();
    assert_eq!(first.delivery_ordinal, Some(1));
    let Some(v5::frame::Body::EventBatch(first)) = first.body else {
        panic!("missing initial batch")
    };
    assert!(first.subscription_id.starts_with("delivery:"));
    let mut parked = payload.len() as u64;
    let mut captures = Vec::new();
    let mut ready = Some(ready);
    for sequence in 0..PULSES {
        if sequence == PULSES / 2 {
            assert!(captures.len() > WINDOW as usize);
            ready.take().unwrap().send(()).unwrap();
            let health: v5::HealthGetResult =
                success(client.call("health.get", support::machine(), vec![]).await);
            assert!(health.data.healthy);
            let mut ordinal = 1;
            exec::timeout(Duration::from_secs(10), async {
                loop {
                    match slow.recv().await.unwrap() {
                        TrackEvent::Frame {
                            subgroup: 0,
                            payload,
                        } => {
                            ordinal += 1;
                            let frame = decode_strict::<v5::Frame>(&payload).unwrap();
                            assert_eq!(frame.delivery_ordinal, Some(ordinal));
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
        let Some(TrackEvent::Frame {
            subgroup: 0,
            payload,
        }) = healthy.recv().await
        else {
            panic!("healthy delivery interrupted at {sequence}")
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
