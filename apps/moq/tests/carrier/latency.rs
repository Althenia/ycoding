use super::{next, websocket_pair, webtransport_pair};
use prost::{Message, Name};
use std::time::Instant;
use ycoding_moq::{Carrier, Incoming};
use ycoding_protocol::{decode_strict, limits, v5};

fn text(value: String) -> v5::LosslessString {
    v5::LosslessString {
        encoding: Some(v5::lossless_string::Encoding::Utf8(value)),
    }
}

fn event(id: u64) -> v5::frame::Body {
    let event_id = format!("evt_fixture_{id}");
    let public = v5::PublicEvent {
        kind: Some(v5::public_event::Kind::SessionTextDelta(
            v5::PublicEventSessionTextDelta {
                id: text(event_id.clone()),
                created: 1.0,
                r#type: 1,
                data: v5::PublicEventSessionTextDeltaData {
                    session_id: text("ses_fixture".into()),
                    assistant_message_id: text("msg_fixture".into()),
                    ordinal: id,
                    delta: text("synthetic text ".repeat(8)),
                },
                ..Default::default()
            },
        )),
    };
    v5::frame::Body::EventBatch(v5::EventBatch {
        subscription_id: "sub_fixture".into(),
        scope: v5::Scope {
            target: Some(v5::scope::Target::Session("ses_fixture".into())),
        },
        source_epoch: "source".into(),
        events: vec![v5::EventRecord {
            event_id,
            created_ms: 1,
            durable: None,
            event: v5::TypedPayload {
                type_name: v5::PublicEvent::full_name(),
                payload: public.encode_to_vec(),
            },
        }],
    })
}

fn frame(id: u64, slot: usize) -> v5::Frame {
    let (ledger, body) = match slot {
        0..=4 => (v5::LedgerClass::Event, event(id)),
        5 | 6 => {
            let (transfer, data) = if slot == 5 {
                ("terminal", b"synthetic terminal output\n".repeat(160))
            } else {
                ("attachment", vec![0x37; 32768])
            };
            (
                v5::LedgerClass::Bulk,
                v5::frame::Body::BulkPiece(v5::BulkPiece {
                    transfer_id: transfer.into(),
                    index: (id / 8) as u32,
                    offset: (id / 8) * data.len() as u64,
                    data,
                }),
            )
        }
        _ => (
            v5::LedgerClass::Tiny,
            v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::Ping(v5::Ping { id })),
            }),
        ),
    };
    v5::Frame {
        revision: 5,
        connection_epoch: Some("carrier-fixture".into()),
        ledger: Some(ledger as i32),
        delivery_ordinal: Some(id + 1),
        body: Some(body),
        ..Default::default()
    }
}

async fn measure(tx: Carrier, mut rx: Carrier) {
    let mut samples: [Vec<u128>; 4] = Default::default();
    for burst in 0..120 {
        let frames: Vec<_> = (0..8)
            .map(|slot| frame(8 * burst + slot as u64, slot))
            .collect();
        let mut sent = Vec::new();
        for frame in &frames {
            let bytes = frame.encode_to_vec();
            sent.push(Instant::now());
            assert!(tx.send(bytes));
        }
        for (slot, expected) in frames.into_iter().enumerate() {
            let Incoming::Frame(bytes) = next(&mut rx).await else {
                panic!("missing frame")
            };
            let elapsed = sent[slot].elapsed().as_micros();
            assert_eq!(decode_strict::<v5::Frame>(&bytes).unwrap(), expected);
            if burst >= 20 {
                samples[slot.saturating_sub(4)].push(elapsed);
            }
        }
    }
    for (label, mut values) in ["text", "terminal_bulk", "attachment_bulk", "ping"]
        .into_iter()
        .zip(samples)
    {
        values.sort_unstable();
        let percentile = |p: usize| values[(values.len() * p).div_ceil(100) - 1];
        println!(
            "carrier_latency_us kind={label} count={} p50={} p95={} p99={} max={}",
            values.len(),
            percentile(50),
            percentile(95),
            percentile(99),
            percentile(100)
        );
    }
}

#[compio::test]
#[ignore = "loopback carrier latency measurement"]
async fn qmux_mixed_bursts() {
    let (initiator, responder) = websocket_pair(limits::CLIENT_FRAME_BYTES).await;
    measure(initiator, responder).await;
}

#[compio::test]
#[ignore = "loopback carrier latency measurement"]
async fn webtransport_mixed_bursts() {
    let (initiator, responder) = webtransport_pair(limits::CLIENT_FRAME_BYTES).await;
    measure(initiator, responder).await;
}

#[compio::test]
#[ignore = "loopback carrier latency measurement"]
async fn qmux_responder_mixed_bursts() {
    let (initiator, responder) = websocket_pair(limits::CLIENT_FRAME_BYTES).await;
    measure(responder, initiator).await;
}

#[test]
#[ignore = "synthetic carrier frame codec measurement"]
fn mixed_frame_codec_cost() {
    for (slot, kind) in [
        (0, "text"),
        (5, "terminal_bulk"),
        (6, "attachment_bulk"),
        (7, "ping"),
    ] {
        let mut encode = Vec::new();
        let mut decode = Vec::new();
        for id in 0..1200 {
            let expected = frame(id, slot);
            let start = Instant::now();
            let bytes = expected.encode_to_vec();
            let encoded = Instant::now();
            let result = decode_strict::<v5::Frame>(&bytes).unwrap();
            let decoded = Instant::now();
            assert_eq!(expected, result);
            if id >= 200 {
                encode.push(encoded.duration_since(start).as_nanos());
                decode.push(decoded.duration_since(encoded).as_nanos());
            }
        }
        for (operation, mut times) in [("encode", encode), ("decode", decode)] {
            times.sort_unstable();
            println!(
                "frame_codec_ns kind={kind} operation={operation} count={} p50={} p95={} p99={}",
                times.len(),
                times[499],
                times[949],
                times[989]
            );
        }
    }
}
