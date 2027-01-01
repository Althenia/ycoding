#![allow(dead_code)]

#[path = "../src/convert.rs"]
mod convert;
#[path = "../src/log.rs"]
mod log;
#[path = "../src/message.rs"]
mod message;
mod support;
mod dispatch {
    pub use ycoding_runtime::Failure;
}

use compio::{
    BufResult,
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
};
use maitake_sync::Mutex;
use prost::{Message, Name};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use support::{Client, session_scope, start, success, text, units, world};
use ycoding_core::{
    resources::{
        agent, attachment_store,
        catalog::{Catalog, models_dev},
        credential, model,
    },
    session::{
        log::Entry,
        run_coordinator::Coordinator,
        runner::{Executor, Local, Services, WallClock},
        store::Service,
    },
    tools::registry::Registry,
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonObject, JsonValue, LosslessString, ObjectEncoder,
        parse_json, session, session_event, session_message, session_revert, stringify_json,
    },
    ycoding_store::{
        Client as Store, KeyPart,
        session::{self as tables, NewEvent, SessionTable},
        tuple_key,
    },
};
use ycoding_protocol::{
    decode_strict,
    domain_json::{self, Domain},
    v5,
};
use ycoding_runtime::{LocalAuth, standard};

static SERIAL: Mutex<()> = Mutex::new(());

fn global() -> v5::Scope {
    v5::Scope {
        target: Some(v5::scope::Target::Global(v5::Empty {})),
    }
}
const SESSION: &str = "ses_wire_events";

fn hex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn fixtures() -> JsonValue {
    parse_json(include_str!("session_log_events/expectations.json")).unwrap()
}

fn string(value: &JsonValue) -> String {
    let JsonValue::String(text) = value else {
        panic!("expected string")
    };
    text.to_utf8().unwrap()
}

fn cases() -> Vec<(String, Entry, Vec<u8>, Vec<u8>)> {
    let fixtures = fixtures();
    message::J(&fixtures)
        .field("cases")
        .unwrap()
        .items()
        .unwrap()
        .iter()
        .map(|value| {
            let value = message::J(value);
            let event =
                session_event::DurableEvent::decode(value.field("event").unwrap().0).unwrap();
            let durable = event.0.durable.as_ref().unwrap();
            let entry = Entry {
                seq: durable.seq.get(),
                version: durable.version.get(),
                event,
            };
            (
                string(value.field("name").unwrap().0),
                entry,
                hex(&string(value.field("hex").unwrap().0)),
                hex(&string(value.field("streamHex").unwrap().0)),
            )
        })
        .collect()
}

#[test]
fn ts_encoder_cases_cover_every_public_durable_variant_and_preserve_envelopes() {
    let cases = cases();
    let id = session::Id::new(SESSION).unwrap();
    let epoch = LosslessString::from("source-epoch-test");
    let expected = session_event::public_durable_definitions()
        .into_iter()
        .map(|event| event.event_type)
        .collect::<BTreeSet<_>>();
    assert_eq!(
        cases
            .iter()
            .map(|(_, entry, _, _)| entry.event.0.event_type.clone())
            .collect::<BTreeSet<_>>(),
        expected
    );
    assert_eq!(expected.len(), 85);
    assert!(!expected.contains(&"session.tool.progress".into()));
    assert!(log::excluded("session.tool.progress.1"));
    for (name, entry, expected, _) in cases {
        let record =
            log::record(&entry, &id, &epoch).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert_eq!(record.item.encode_to_vec(), expected, "TS bytes/{name}");
        let expected = decode_strict::<v5::SessionLogItem>(&expected).unwrap();
        assert_eq!(record.item, expected, "{name}");
        assert_eq!(
            record.item.encode_to_vec(),
            expected.encode_to_vec(),
            "{name}"
        );
        assert_eq!(record.event_id, "evt_wire_fixture", "{name}");
        assert_eq!(record.created_ms, 42, "{name}");
        assert_eq!(record.seq, entry.seq as u64, "{name}");
        assert_eq!(record.version, entry.version as u32, "{name}");
    }
}

#[test]
fn coordination_permission_assessments_keep_every_optional_coordination_field_distinct() {
    let id = session::Id::new(SESSION).unwrap();
    let epoch = LosslessString::from("source-epoch-test");
    let project = |name: &str| {
        let (_, entry, expected, _) = cases()
            .into_iter()
            .find(|(case, _, _, _)| case == name)
            .unwrap_or_else(|| panic!("missing {name}"));
        let record = log::record(&entry, &id, &epoch).unwrap();
        assert_eq!(record.item.encode_to_vec(), expected, "{name}");
        let Some(v5::session_log_item::Kind::Value62(item)) = record.item.kind else {
            panic!("{name}: permission assessment expected")
        };
        item.data
    };
    let full = project("session.permission.assessed/coordination");
    assert_eq!((full.actor, full.confidence), (Some(1), Some(0.75)));
    assert_eq!(
        units(full.coordinator_session_id.as_ref().unwrap()),
        "ses_coordinator"
    );
    assert!(full.group_id.is_some() && full.rationale.is_some());
    let actor = project("session.permission.assessed/coordination-actor-only");
    assert_eq!(actor.actor, Some(1));
    assert!(actor.coordinator_session_id.is_some());
    assert!(actor.group_id.is_none() && actor.rationale.is_none() && actor.confidence.is_none());
    let group = project("session.permission.assessed/coordination-group-only");
    assert_eq!(units(group.group_id.as_ref().unwrap()), "grp_fixture");
    assert!(
        group.actor.is_none()
            && group.coordinator_session_id.is_none()
            && group.rationale.is_none()
    );
    let rationale = project("session.permission.assessed/coordination-rationale-only");
    assert_eq!(units(rationale.rationale.as_ref().unwrap()).len(), 500);
    assert!(rationale.actor.is_none() && rationale.group_id.is_none());
}

#[test]
fn autonomy_updated_cases_carry_canonical_domain_states() {
    let states = cases()
        .into_iter()
        .filter(|(_, entry, _, _)| {
            entry.event.0.event_type.as_str() == Some("session.autonomy.updated")
        })
        .map(|(name, entry, _, _)| (name, entry.event.0.data.0.get(&"state".into()).cloned()))
        .collect::<Vec<_>>();
    assert_eq!(states.len(), 15);
    for (name, state) in states {
        let state = state.unwrap_or_else(|| panic!("{name}: state"));
        assert_eq!(
            ycoding_core::session::autonomy::State::read(Some(&state)).encode(),
            state,
            "{name}"
        );
    }
}

#[test]
fn diagnostic_reasons_survive_guardrail_and_review_history_projection() {
    let id = session::Id::new(SESSION).unwrap();
    let epoch = LosslessString::from("source-epoch-test");
    for (kind, reasons) in [
        (
            "session.guardrail.escalated",
            &[
                ("unavailable", 1),
                ("invalid-request", 2),
                ("provider-failed", 3),
                ("timeout", 4),
                ("input-too-large", 5),
                ("invalid-output", 6),
                ("refused", 7),
                ("truncated-output", 8),
                ("unsupported-output", 9),
                ("escalated", 10),
                ("low_confidence", 11),
                ("conflicting_grades", 12),
            ][..],
        ),
        (
            "session.review.deferred",
            &[
                ("unavailable", 10),
                ("invalid-request", 11),
                ("provider-failed", 12),
                ("timeout", 7),
                ("input-too-large", 13),
                ("invalid-output", 14),
                ("refused", 3),
                ("truncated-output", 15),
                ("unsupported-output", 16),
                ("conflicting_grades", 17),
            ][..],
        ),
    ] {
        let mut entry = cases()
            .into_iter()
            .find(|(_, entry, _, _)| entry.event.0.event_type.as_str() == Some(kind))
            .unwrap()
            .1;
        for (reason, ordinal) in reasons {
            entry
                .event
                .0
                .data
                .0
                .insert("reason".into(), JsonValue::String((*reason).into()));
            let record = log::record(&entry, &id, &epoch)
                .unwrap_or_else(|error| panic!("{kind}/{reason}: {error:?}"));
            let actual = match record.item.kind.unwrap() {
                v5::session_log_item::Kind::Value54(item) => item.data.reason,
                v5::session_log_item::Kind::Value56(item) => Some(item.data.reason),
                _ => panic!("unexpected projected event"),
            };
            assert_eq!(actual, Some(*ordinal), "{kind}/{reason}");
        }
    }
}

#[test]
fn synced_empty_zero_and_safe_maximum_match_ts_encoder() {
    let fixtures = fixtures();
    for case in message::J(&fixtures)
        .field("synced")
        .unwrap()
        .items()
        .unwrap()
    {
        let case = message::J(case);
        let seq = match case.field("seq").unwrap().0 {
            JsonValue::Null => None,
            JsonValue::Number(number) => Some(*number as i64),
            _ => panic!("seq"),
        };
        assert_eq!(
            log::synced(
                &session::Id::new(SESSION).unwrap(),
                seq,
                &"source-epoch-test".into()
            )
            .encode_to_vec(),
            hex(&string(case.field("hex").unwrap().0))
        );
    }
}

#[test]
fn unknown_future_variants_versions_and_inconsistent_positions_are_rejected() {
    let id = session::Id::new(SESSION).unwrap();
    let epoch = LosslessString::from("source-epoch-test");
    let entry = cases().remove(0).1;
    let mut future = entry.clone();
    future.event.0.event_type = "session.future".into();
    assert!(log::record(&future, &id, &epoch).is_err());
    let mut version = entry.clone();
    version.version += 1;
    assert!(log::record(&version, &id, &epoch).is_err());
    let mut sequence = entry.clone();
    sequence.seq += 1;
    assert!(log::record(&sequence, &id, &epoch).is_err());
    assert!(log::record(&entry, &session::Id::new("ses_other").unwrap(), &epoch).is_err());
    let mut identifier = entry.clone();
    identifier.event.0.id =
        ycoding_core::ycoding_schema::event::Id::new(LosslessString::from_utf16(vec![
            101, 118, 116, 95, 0xd800,
        ]))
        .unwrap();
    assert!(log::record(&identifier, &id, &epoch).is_err());
    for excluded in [
        "session.profile.bound.1",
        "session.input.edited.1",
        "session.question.settled.1",
        "session.guardrail.approved.1",
        "session.guardrail.approved.2",
        "session.usage.recorded.1",
        "session.provider.request.recorded.1",
        "session.provider.request.recorded.2",
        "session.harness.before.1",
        "session.harness.after.1",
        "session.compaction.admitted.1",
        "session.compaction.started.1",
        "session.compaction.ended.1",
        "session.compaction.failed.1",
        "session.compaction.replaced.1",
    ] {
        assert!(log::excluded(excluded), "{excluded}");
    }
    assert!(!log::excluded("session.profile.bound.2"));
    assert!(!log::excluded("session.future.1"));
}

async fn until(client: &mut Client, done: impl Fn(&Client) -> bool) {
    ycoding_core::exec::timeout(Duration::from_secs(20), async {
        while !done(client) {
            assert!(client.close.is_none(), "stream closed: {:?}", client.close);
            client.step().await;
        }
    })
    .await
    .expect("stream did not reach its deterministic boundary");
}

fn records(client: &Client, sub: &str) -> Vec<v5::EventRecord> {
    client
        .batches
        .iter()
        .filter(|batch| batch.subscription_id == sub)
        .flat_map(|batch| batch.events.iter())
        .cloned()
        .collect()
}

fn durable_records(client: &Client, sub: &str) -> Vec<v5::EventRecord> {
    records(client, sub)
        .into_iter()
        .filter(|record| record.durable.is_some())
        .map(|record| support::session_log_record(&record))
        .filter(|record| {
            !matches!(
                v5::SessionLogItem::decode(record.event.payload.as_slice())
                    .unwrap()
                    .kind,
                Some(v5::session_log_item::Kind::Value52(_))
            )
        })
        .collect()
}

async fn subscribe(
    client: &mut Client,
    id: &str,
    log: bool,
    after: Option<u64>,
    follow: bool,
) -> String {
    let scope = session_scope(id);
    let request = if log {
        client
            .send(
                "session.log",
                scope.clone(),
                v5::SessionLogRequest {
                    params: v5::SessionLogRequestParams {
                        session_id: text(id),
                    },
                    query: v5::SessionLogRequestQuery {
                        after,
                        follow: Some(follow),
                    },
                }
                .encode_to_vec(),
            )
            .await
    } else {
        client
            .send(
                "event.subscribe",
                v5::Scope {
                    target: Some(v5::scope::Target::Global(v5::Empty {})),
                },
                v5::EventSubscribeRequest {
                    scope: scope.clone(),
                }
                .encode_to_vec(),
            )
            .await
    };
    client.subscribe_events(&request, scope).await
}

async fn seed_in(store: &Store, id: &str) {
    let mut row = store
        .snapshot()
        .unwrap()
        .get::<SessionTable>(&tuple_key(&[KeyPart::String(&"ses_rich".into())]))
        .unwrap()
        .unwrap();
    row.id = id.into();
    store
        .submit(move |tx| SessionTable::insert(tx, &row))
        .unwrap()
        .await
        .unwrap();
}

async fn seed(id: &str) {
    seed_in(&world().store, id).await;
}

async fn append_in(store: &Store, event: NewEvent) {
    store
        .submit(move |tx| tables::append(tx, &event, None))
        .unwrap()
        .await
        .unwrap();
}

async fn append(event: NewEvent) {
    append_in(&world().store, event).await;
}

async fn seed_historical_in(store: &Store, event: NewEvent) {
    store
        .submit(move |tx| {
            let previous = tx.get::<tables::SequenceTable>(&tuple_key(&[KeyPart::String(
                &event.aggregate_id,
            )]))?;
            let seq = previous.as_ref().map_or(0, |row| row.seq + 1);
            tables::SequenceTable::put(
                tx,
                &tables::Sequence {
                    aggregate_id: event.aggregate_id.clone(),
                    seq,
                    owner_id: previous.and_then(|row| row.owner_id),
                },
            )?;
            tables::EventTable::insert(
                tx,
                &tables::Event {
                    id: event.id,
                    aggregate_id: event.aggregate_id,
                    seq,
                    created: event.created,
                    type_: event.type_,
                    data: event.data,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
}

async fn seed_historical(event: NewEvent) {
    seed_historical_in(&world().store, event).await;
}

fn stream_event(index: usize, entry: &Entry) -> NewEvent {
    NewEvent {
        id: format!("evt_wire_stream_{index}").as_str().into(),
        aggregate_id: SESSION.into(),
        created: 42,
        type_: format!(
            "{}.{}",
            entry.event.0.event_type.as_str().unwrap(),
            entry.version
        )
        .as_str()
        .into(),
        data: entry.event.0.data.encode(),
    }
}

fn ends_the_lifecycle(entry: &Entry) -> bool {
    format!(
        "{}.{}",
        entry.event.0.event_type.as_str().unwrap(),
        entry.version
    ) == "session.deleted.2"
}

#[compio::test]
async fn both_wire_operations_deliver_every_ts_case_in_order_and_filter_only_internal_history() {
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        seed(SESSION).await;
        let server = start(support::services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let live = subscribe(&mut client, SESSION, false, None, true).await;
        let fixtures = cases();
        let publish = async {
            for (index, (_, entry, _, _)) in fixtures.iter().enumerate() {
                let event = stream_event(index, entry);
                if ends_the_lifecycle(entry) {
                    seed_historical(event).await;
                } else {
                    append(event).await;
                }
            }
        };
        let live_indexes = fixtures.iter().enumerate().filter(|(_, (_, entry, _, _))| !ends_the_lifecycle(entry)).map(|(index, _)| index).collect::<Vec<_>>();
        futures_util::future::join(publish, until(&mut client, |client| {
            durable_records(client, &live).len() >= live_indexes.len()
        })).await;
        for (index, (kind, data)) in [
            ("session.usage.recorded.1", r#"{"sessionID":"ses_wire_events","source":"title","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}"#),
            ("session.profile.bound.1", r#"{"sessionID":"ses_wire_events"}"#),
            ("session.compaction.admitted.1", r#"{"sessionID":"ses_wire_events","inputID":"msg_historical"}"#),
        ].into_iter().enumerate() {
            append(NewEvent { id: format!("evt_wire_internal_{index}").as_str().into(), aggregate_id: SESSION.into(), created: 42, type_: kind.into(), data: parse_json(data).unwrap() }).await;
        }
        world().core.events.publish(ycoding_core::event_feed::Ephemeral { id: "evt_wire_ephemeral".into(), created: 42, session: Some(session::Id::new(SESSION).unwrap()), metadata: None, location: None, data: ycoding_core::event_feed::Data::decode("session.prediction.updated", &parse_json(r#"{"sessionID":"ses_wire_events","sourceMessageID":"msg_fixture","text":"A prediction"}"#).unwrap()).unwrap() });
        let replay = subscribe(&mut client, SESSION, true, None, false).await;
        until(&mut client, |client| client.ended.contains(&replay) && durable_records(client, &live).len() >= live_indexes.len()).await;
        for sub in [&live, &replay] {
            let records = durable_records(&client, sub);
            let indexes = if sub == &live { live_indexes.clone() } else { (0..fixtures.len()).collect() };
            assert_eq!(records.len(), indexes.len(), "{sub}");
            for (record, index) in records.iter().zip(indexes) {
                let (name, _, _, expected) = &fixtures[index];
                assert_eq!(record.event.type_name, v5::SessionLogItem::full_name());
                assert_eq!(record.event.payload, *expected, "{sub}/{name}");
                assert_eq!(record.event_id, format!("evt_wire_stream_{index}"));
                assert_eq!(record.created_ms, 42);
                assert_eq!(record.durable.as_ref().unwrap().sequence, index as u64);
            }
        }
        let replay_records = records(&client, &replay);
        let Some(v5::session_log_item::Kind::Value52(synced)) = v5::SessionLogItem::decode(replay_records.last().unwrap().event.payload.as_slice()).unwrap().kind else { panic!("missing terminal synced") };
        assert_eq!(synced.seq, Some(fixtures.len() as u64 + 2));
        assert_eq!(units(&synced.source_epoch), "source-epoch-test");
        assert!(client.resyncs.is_empty());
        server.shutdown().await.unwrap();
    }).await.unwrap();
}

#[compio::test]
async fn each_terminal_deleted_event_reaches_a_live_subscriber_in_its_own_fresh_world() {
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        let fixtures = cases();
        let terminal = fixtures
            .iter()
            .enumerate()
            .filter(|(_, (_, entry, _, _))| ends_the_lifecycle(entry))
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        assert!(!terminal.is_empty());
        for index in terminal {
            let fresh = support::fresh_world();
            seed_in(&fresh.store, SESSION).await;
            for (prefix, (_, entry, _, _)) in fixtures.iter().enumerate().take(index) {
                seed_historical_in(&fresh.store, stream_event(prefix, entry)).await;
            }
            let services = ycoding_runtime::Services {
                core: Some(fresh.core.clone()),
                ..support::services(LocalAuth::disabled(), false)
            };
            let server = start(services, standard().unwrap()).await;
            let mut client = Client::open(server.address(), &[]).await.unwrap();
            let live = subscribe(&mut client, SESSION, false, None, true).await;
            let (name, entry, _, expected) = &fixtures[index];
            append_in(&fresh.store, stream_event(index, entry)).await;
            until(&mut client, |client| {
                !durable_records(client, &live).is_empty()
            })
            .await;
            let records = durable_records(&client, &live);
            assert_eq!(records.len(), 1, "{name}");
            let record = &records[0];
            assert_eq!(record.event.type_name, v5::SessionLogItem::full_name());
            assert_eq!(record.event.payload, *expected, "{name}");
            assert_eq!(record.event_id, format!("evt_wire_stream_{index}"));
            assert_eq!(record.created_ms, 42);
            assert_eq!(record.durable.as_ref().unwrap().sequence, index as u64);
            assert!(client.resyncs.is_empty());
            server.shutdown().await.unwrap();
        }
    })
    .await
    .unwrap();
}

fn log_read_seq(item: &v5::SessionLogItem) -> u64 {
    match &item.kind {
        Some(v5::session_log_item::Kind::Value76(event)) => event.durable.seq,
        Some(v5::session_log_item::Kind::Value17(event)) => event.durable.seq,
        other => panic!("unexpected {other:?}"),
    }
}

#[compio::test]
async fn log_read_returns_only_selected_views_in_seq_order_with_bulk_pages_and_watermark() {
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        const READ: &str = "ses_log_read";
        seed(READ).await;
        let subject = "s".repeat(500);
        let mut expected = Vec::new();
        for index in 0..300u64 {
            append(NewEvent { id: format!("evt_read_cue_{index}").as_str().into(), aggregate_id: READ.into(), created: 5, type_: "session.cue.detected.1".into(), data: parse_json(&format!(r#"{{"sessionID":"{READ}","cueID":"cue_{index}","kind":"path","subject":"{subject}"}}"#)).unwrap() }).await;
            expected.push(index * 3);
            append(NewEvent { id: format!("evt_read_usage_{index}").as_str().into(), aggregate_id: READ.into(), created: 5, type_: "session.usage.recorded.1".into(), data: parse_json(&format!(r#"{{"sessionID":"{READ}","source":"title","cost":0,"tokens":{{"input":0,"output":0,"reasoning":0,"cache":{{"read":0,"write":0}}}}}}"#)).unwrap() }).await;
            append(NewEvent { id: format!("evt_read_execution_{index}").as_str().into(), aggregate_id: READ.into(), created: 5, type_: "session.execution.started.1".into(), data: parse_json(&format!(r#"{{"sessionID":"{READ}","appServerTurnID":"msg_turn_{index}"}}"#)).unwrap() }).await;
        }
        let server = start(support::services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let read = |after: Option<u64>, limit: Option<u64>, recall: bool, execution: bool| {
            let request = v5::SessionLogReadRequest {
                params: v5::SessionLogReadRequestParams { session_id: text(READ) },
                query: v5::SessionLogReadRequestQuery { after, limit, recall: Some(recall), lifecycle: None, execution: Some(execution) },
            };
            request.encode_to_vec()
        };
        let outcome = client.call("session.log.read", session_scope(READ), read(None, None, true, false)).await;
        assert!(matches!(outcome, ycoding_protocol::connection::Outcome::BulkSuccess { .. }), "recall history over the inline limit settles as typed bulk");
        let first: v5::SessionLogReadResult = success(outcome);
        assert_eq!(first.data.items.len(), 300);
        assert_eq!(first.data.watermark, Some(899));
        assert_eq!(first.data.next, None);
        let seqs = first.data.items.iter().map(log_read_seq).collect::<Vec<_>>();
        assert_eq!(seqs, expected);
        let mut collected = Vec::new();
        let mut after = None;
        loop {
            let page: v5::SessionLogReadResult = success(client.call("session.log.read", session_scope(READ), read(after, Some(100), true, true)).await);
            assert_eq!(page.data.watermark, Some(899));
            collected.extend(page.data.items.iter().map(log_read_seq));
            match page.data.next { Some(next) => after = Some(next), None => break }
        }
        let expected = (0..300).flat_map(|index| [index * 3, index * 3 + 2]).collect::<Vec<_>>();
        assert_eq!(collected, expected);
        let tail: v5::SessionLogReadResult = success(client.call("session.log.read", session_scope(READ), read(Some(896), None, false, true)).await);
        assert_eq!(tail.data.items.len(), 1);
        assert_eq!(tail.data.watermark, Some(899));
        let mut every = Vec::new();
        let mut after = None;
        loop {
            let page: v5::SessionLogReadResult = success(client.call("session.log.read", session_scope(READ), read(after, Some(100), false, false)).await);
            every.extend(page.data.items.iter().map(log_read_seq));
            match page.data.next { Some(next) => after = Some(next), None => break }
        }
        assert_eq!(every, expected, "no selected view reads every visible event");
        server.shutdown().await.unwrap();
    }).await.unwrap();
}

#[compio::test]
async fn log_read_bounds_each_page_in_bytes_and_the_stream_ends_before_a_large_event() {
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(120), async {
        const LARGE: &str = "ses_log_large";
        const BOUND: usize = 8 * 1024 * 1024;
        const MIB: usize = 1024 * 1024;
        seed(LARGE).await;
        let texts = [16, 3 * MIB, 3 * MIB, 3 * MIB, 3 * MIB, 3 * MIB, 9 * MIB, 16]
            .into_iter()
            .zip('a'..)
            .map(|(length, letter)| letter.to_string().repeat(length))
            .collect::<Vec<_>>();
        for (ordinal, value) in texts.iter().enumerate() {
            append(NewEvent {
                id: format!("evt_log_large_{ordinal}").as_str().into(),
                aggregate_id: LARGE.into(),
                created: 5,
                type_: "session.text.ended.1".into(),
                data: parse_json(&format!(r#"{{"sessionID":"{LARGE}","assistantMessageID":"msg_log_large","ordinal":{ordinal},"text":"{value}"}}"#)).unwrap(),
            })
            .await;
        }
        let server = start(
            support::services(LocalAuth::disabled(), true),
            standard().unwrap(),
        )
        .await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let mut pages = Vec::new();
        let mut after = None;
        loop {
            let request = v5::SessionLogReadRequest {
                params: v5::SessionLogReadRequestParams {
                    session_id: text(LARGE),
                },
                query: v5::SessionLogReadRequestQuery {
                    after,
                    limit: Some(16),
                    recall: None,
                    lifecycle: None,
                    execution: None,
                },
            };
            let page: v5::SessionLogReadResult = success(
                client
                    .call("session.log.read", session_scope(LARGE), request.encode_to_vec())
                    .await,
            );
            let bytes = page
                .data
                .items
                .iter()
                .map(|item| prost::encoding::message::encoded_len(1, item))
                .sum::<usize>();
            assert!(
                page.data.items.len() == 1 || bytes <= BOUND,
                "{} events take {bytes} bytes",
                page.data.items.len()
            );
            let delivered = page
                .data
                .items
                .iter()
                .map(|item| {
                    let Some(v5::session_log_item::Kind::Value34(event)) = &item.kind else {
                        panic!("unexpected log item");
                    };
                    let seq = event.durable.seq;
                    assert!(
                        units(&event.data.text) == texts[seq as usize],
                        "event {seq} is not whole"
                    );
                    seq
                })
                .collect::<Vec<_>>();
            let last = delivered.last().copied();
            pages.push(delivered);
            let Some(next) = page.data.next else {
                break;
            };
            assert_eq!(Some(next), last);
            after = Some(next);
        }
        assert_eq!(
            pages,
            [vec![0, 1, 2], vec![3, 4], vec![5], vec![6], vec![7]]
        );
        let replay = subscribe(&mut client, LARGE, true, None, false).await;
        until(&mut client, |client| client.ended.contains(&replay)).await;
        let streamed = records(&client, &replay);
        assert_eq!(
            streamed
                .iter()
                .map(|record| record.durable.as_ref().unwrap().sequence)
                .collect::<Vec<_>>(),
            [0],
            "the stream stops before the first large event and sends no log.synced"
        );
        assert_eq!(client.close, None);
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn a_followed_log_sends_one_marker_and_then_each_visible_append_once_on_the_regular_connection()
 {
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(30), async {
        const FOLLOW: &str = "ses_log_follow";
        seed(FOLLOW).await;
        let renamed = |ordinal: u64| NewEvent {
            id: format!("evt_follow_renamed_{ordinal}").as_str().into(),
            aggregate_id: FOLLOW.into(),
            created: 5,
            type_: "session.renamed.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{FOLLOW}","title":"Title {ordinal}"}}"#
            ))
            .unwrap(),
        };
        let excluded = |ordinal: u64| NewEvent {
            id: format!("evt_follow_usage_{ordinal}").as_str().into(),
            aggregate_id: FOLLOW.into(),
            created: 5,
            type_: "session.usage.recorded.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{FOLLOW}","source":"title","cost":0,"tokens":{{"input":0,"output":0,"reasoning":0,"cache":{{"read":0,"write":0}}}}}}"#
            ))
            .unwrap(),
        };
        append(renamed(0)).await;
        let server = start(
            support::services(LocalAuth::disabled(), true),
            standard().unwrap(),
        )
        .await;
        let mut client = Client::open_with_options(
            server.address(),
            &[],
            ycoding_protocol::connection::Budgets::default(),
            ycoding_moq::Options::legacy(ycoding_protocol::limits::SERVER_FRAME_BYTES),
        )
        .await
        .unwrap();
        let follow = subscribe(&mut client, FOLLOW, true, None, true).await;
        let position = |record: &v5::EventRecord| {
            let kind = v5::SessionLogItem::decode(record.event.payload.as_slice())
                .unwrap()
                .kind;
            (
                matches!(kind, Some(v5::session_log_item::Kind::Value52(_))),
                record.durable.as_ref().unwrap().sequence,
            )
        };
        let delivered = |client: &Client, seq: u64| {
            records(client, &follow)
                .iter()
                .any(|record| position(record) == (false, seq))
        };
        until(&mut client, |client| {
            records(client, &follow)
                .iter()
                .any(|record| position(record).0)
        })
        .await;
        for (hidden, visible) in [(1, 2), (3, 4)] {
            append(excluded(hidden)).await;
            ycoding_core::exec::sleep(Duration::from_millis(200)).await;
            append(renamed(visible)).await;
            until(&mut client, |client| delivered(client, visible)).await;
        }
        assert_eq!(
            records(&client, &follow)
                .iter()
                .map(position)
                .collect::<Vec<_>>(),
            [(false, 0), (true, 0), (false, 2), (false, 4)]
        );
        assert!(!client.ended.contains(&follow));
        assert_eq!(client.close, None);
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn unknown_durable_events_end_only_their_streams_without_advancing_or_closing_the_connection()
{
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(30), async {
        let id = "ses_wire_future";
        let sibling = "ses_wire_future_sibling";
        seed(id).await;
        seed(sibling).await;
        let server = start(
            support::services(LocalAuth::disabled(), true),
            standard().unwrap(),
        )
        .await;
        let mut live = Client::open(server.address(), &[]).await.unwrap();
        let live_sub = subscribe(&mut live, id, false, None, true).await;
        let sibling_sub = subscribe(&mut live, sibling, false, None, true).await;
        let mut replay = Client::open(server.address(), &[]).await.unwrap();
        let replay_sub = subscribe(&mut replay, id, true, None, true).await;
        until(&mut replay, |client| {
            !records(client, &replay_sub).is_empty()
        })
        .await;
        replay.batches.clear();
        append(NewEvent {
            id: "evt_future".into(),
            aggregate_id: id.into(),
            created: 42,
            type_: "session.future.1".into(),
            data: ObjectEncoder::new().field("sessionID", id).finish(),
        })
        .await;
        until(&mut live, |client| client.ended.contains(&live_sub)).await;
        until(&mut replay, |client| client.ended.contains(&replay_sub)).await;
        assert!(records(&replay, &replay_sub).is_empty());
        append(NewEvent {
            id: "evt_sibling_after_future".into(),
            aggregate_id: sibling.into(),
            created: 43,
            type_: "session.renamed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", sibling)
                .field("title", "Sibling")
                .finish(),
        })
        .await;
        until(&mut live, |client| {
            records(client, &sibling_sub)
                .iter()
                .any(|record| record.event_id == "evt_sibling_after_future")
        })
        .await;
        assert!(!live.ended.contains(&sibling_sub));
        assert_eq!(live.close, None);
        assert_eq!(replay.close, None);
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn reviewed_child_provenance_keeps_root_identity_and_independent_replay_cursors() {
    let _serial = SERIAL.lock().await;
    let root = "ses_provenance_root";
    let child = "ses_provenance_child";
    let sibling = "ses_provenance_sibling";
    for id in [root, child, sibling] {
        seed(id).await;
    }
    let server = start(
        support::services(LocalAuth::disabled(), true),
        standard().unwrap(),
    )
    .await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let live = subscribe(&mut client, root, false, None, true).await;
    let request = client
        .send(
            "event.subscribe",
            global(),
            v5::EventSubscribeRequest { scope: global() }.encode_to_vec(),
        )
        .await;
    let global_live = client.subscribe_events(&request, global()).await;
    for index in 0..4 {
        append(NewEvent {
            id: format!("evt_provenance_child_{index}").into(),
            aggregate_id: child.into(),
            created: 10 + index,
            type_: "session.renamed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", child)
                .field("title", "Child")
                .finish(),
        })
        .await;
    }
    for (id, kind, created, data) in [
        (
            "evt_provenance_dismissed",
            "session.guardrail.dismissed.1",
            20,
            format!(
                r#"{{"sessionID":"{root}","reviewSessionID":"{child}","ruleID":"standard.review.outside-repository","confidence":0.95,"source":{{"messageID":"msg_provenance","callID":"call_provenance"}}}}"#
            ),
        ),
        (
            "evt_provenance_decided",
            "session.guardrail.decided.1",
            30,
            format!(
                r#"{{"sessionID":"{root}","reviewSessionID":"{child}","requestID":"grq_provenance","reply":"once","decidedBy":"decision-model","choice":"approve","confidence":0.91,"ruleIDs":["custom.review"],"source":{{"messageID":"msg_provenance","callID":"call_provenance"}}}}"#
            ),
        ),
    ] {
        append(NewEvent {
            id: id.into(),
            aggregate_id: root.into(),
            created,
            type_: kind.into(),
            data: parse_json(&data).unwrap(),
        })
        .await;
    }
    let root_replay = subscribe(&mut client, root, true, None, false).await;
    let child_replay = subscribe(&mut client, child, true, Some(2), false).await;
    let sibling_replay = subscribe(&mut client, sibling, true, None, false).await;
    until(&mut client, |client| {
        [&root_replay, &child_replay, &sibling_replay]
            .iter()
            .all(|subscription| client.ended.contains(*subscription))
            && durable_records(client, &live).len() == 2
            && durable_records(client, &global_live).len() >= 6
    })
    .await;
    let expected = durable_records(&client, &root_replay);
    assert_eq!(expected.len(), 2);
    assert_eq!(durable_records(&client, &live), expected);
    assert_eq!(
        durable_records(&client, &global_live)
            .into_iter()
            .filter(|record| record.durable.as_ref().unwrap().aggregate_id == root)
            .collect::<Vec<_>>(),
        expected,
    );
    for (index, record) in expected.iter().enumerate() {
        assert_eq!(record.durable.as_ref().unwrap().aggregate_id, root);
        assert_eq!(record.durable.as_ref().unwrap().sequence, index as u64);
        match v5::SessionLogItem::decode(record.event.payload.as_slice())
            .unwrap()
            .kind
            .unwrap()
        {
            v5::session_log_item::Kind::Value53(event) => {
                assert_eq!(units(&event.durable.aggregate_id), root);
                assert_eq!(units(&event.data.session_id), root);
                assert_eq!(units(&event.data.review_session_id), child);
                let source = event.data.source.unwrap();
                assert_eq!(units(&source.message_id), "msg_provenance");
                assert_eq!(units(&source.call_id), "call_provenance");
            }
            v5::session_log_item::Kind::Value55(event) => {
                assert_eq!(units(&event.durable.aggregate_id), root);
                assert_eq!(units(&event.data.session_id), root);
                assert_eq!(units(&event.data.review_session_id), child);
                assert_eq!(event.data.choice, Some(2));
                assert_eq!(event.data.decided_by, Some(1));
            }
            _ => panic!("unexpected provenance branch"),
        }
    }
    let child_records = durable_records(&client, &child_replay);
    assert_eq!(child_records.len(), 1);
    assert_eq!(child_records[0].event_id, "evt_provenance_child_3");
    assert_eq!(child_records[0].durable.as_ref().unwrap().sequence, 3);
    assert!(durable_records(&client, &sibling_replay).is_empty());
    for (subscription, sequence) in [
        (&root_replay, Some(1)),
        (&child_replay, Some(3)),
        (&sibling_replay, None),
    ] {
        let terminal = records(&client, subscription);
        let Some(v5::session_log_item::Kind::Value52(synced)) =
            v5::SessionLogItem::decode(terminal.last().unwrap().event.payload.as_slice())
                .unwrap()
                .kind
        else {
            panic!("missing synced watermark")
        };
        assert_eq!(synced.seq, sequence);
    }
    let mut reconnected = Client::open(server.address(), &[]).await.unwrap();
    let resumed = subscribe(&mut reconnected, root, true, Some(0), false).await;
    until(&mut reconnected, |client| client.ended.contains(&resumed)).await;
    assert_eq!(durable_records(&reconnected, &resumed), expected[1..]);
    assert!(client.resyncs.is_empty());
    assert!(reconnected.resyncs.is_empty());
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn real_runner_flow_preserves_order_follow_watermark_cursor_and_full_values_on_both_operations()
 {
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        let id = "ses_wire_runner";
        seed(id).await;
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", provider.local_addr().unwrap());
        let provider_task = ycoding_core::exec::spawn_local(async move {
            let (mut socket, _) = provider.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = Vec::with_capacity(4096);
            let boundary = loop {
                buffer.clear();
                let BufResult(read, next) = socket.read(buffer).await;
                buffer = next;
                let read = read.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
                if let Some(boundary) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") { break boundary + 4; }
            };
            let length = std::str::from_utf8(&request[..boundary]).unwrap().lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|value| value.trim().parse::<usize>().unwrap())).unwrap();
            while request.len() - boundary < length {
                buffer.clear();
                let BufResult(read, next) = socket.read(buffer).await;
                buffer = next;
                let read = read.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
            }
            let request = parse_json(std::str::from_utf8(&request[boundary..boundary + length]).unwrap()).unwrap();
            assert!(ycoding_core::ycoding_schema::stringify_json(&request).contains("Answer the prompt"));
            let first = "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Think\"},\"finish_reason\":null}]}\n\n";
            let rest = "data: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Answer\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"reply\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{first}", first.len() + rest.len())).await.0.unwrap();
            socket.flush().await.unwrap();
            ycoding_core::exec::sleep(Duration::from_millis(1200)).await;
            socket.write_all(rest).await.0.unwrap();
        });
        let mut catalog = Catalog::new(models_dev::normalize(&parse_json(include_str!("../../core/tests/fixtures/model-catalog/models-dev-reasoning.json")).unwrap()).unwrap());
        catalog.configure(&[parse_json(&format!(r#"{{"model":{{"providerID":"openai","model":"gpt-reasoning"}},"providers":{{"openai":{{"package":"@ycoding-ai/ai/providers/openai-compatible","settings":{{"apiKey":"fixture","baseURL":"{endpoint}"}}}}}}}}"#)).unwrap()]).unwrap();
        let root = std::env::temp_dir().join(format!("ycoding-wire-runner-{}", std::process::id()));
        let registry = Arc::new(Registry::new(
            Arc::new(ycoding_core::resources::tool_output_store::Store::new(&ycoding_core::resources::config::Roots::development(&root).unwrap())),
            None, Default::default(), Arc::new(|left, right| left.cmp(right)),
        ));
        let session_id = session::Id::new(id).unwrap();
        let (session, location) = world().core.locations.session(&session_id).unwrap();
        let clock: Arc<dyn ycoding_core::session::runner::Clock> = Arc::new(WallClock);
        let runner = Local::new(Services {
            generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
            snapshots: None,
            store: Service::new(world().store.clone()), events: world().core.events.clone(), location: session.location,
            models: Arc::new(model::Resolver::new(catalog)), agents: ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![agent::empty("build".into())])),
            credentials: credential::Service::new(world().store.clone()), tools: registry,
            attachments: Arc::new(attachment_store::Store::new(root.join("attachments")).unwrap()), instructions: Vec::new(), analysis: None,
            clock, executor: Arc::new(Executor::new(Executor::http_client().unwrap())),
            compaction: Default::default(), guardrails: location.guardrails.clone(), helpers: Default::default(), skill_resolver: None, claude: None, auth: None,
            configuration: None, image_analyzer: None, extensions: Vec::new(), session_tools: None,
        });
        let coordinator = Coordinator::new(Arc::new(runner));
        let server = start(support::services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let live = subscribe(&mut client, id, false, None, true).await;
        let global_request = client.send("event.subscribe", global(), v5::EventSubscribeRequest { scope: global() }.encode_to_vec()).await;
        let global_live = client.subscribe_events(&global_request, global()).await;
        let follow = subscribe(&mut client, id, true, None, true).await;
        until(&mut client, |client| records(client, &follow).iter().any(|record| matches!(v5::SessionLogItem::decode(record.event.payload.as_slice()).unwrap().kind, Some(v5::session_log_item::Kind::Value52(_))))).await;
        let initial = records(&client, &follow);
        let Some(v5::session_log_item::Kind::Value52(synced)) = v5::SessionLogItem::decode(initial[0].event.payload.as_slice()).unwrap().kind else { panic!("initial watermark") };
        assert_eq!(synced.seq, None);
        let _: v5::SessionPromptResult = success(client.call("session.prompt", session_scope(id), v5::SessionPromptRequest {
            params: v5::SessionPromptRequestParams { session_id: text(id) }, payload: v5::SessionPromptRequestPayload {
                id: Some(text("msg_wire_runner_input")), text: text("Answer the prompt"), files: None, agents: None, metadata: None, delivery: Some(1), resume: Some(false), text_upload: None,
},
        }.encode_to_vec()).await);
        coordinator.run(&session_id).await.unwrap();
        provider_task.await.unwrap();
        coordinator.shutdown().await.unwrap();
        let replay = subscribe(&mut client, id, true, None, false).await;
        until(&mut client, |client| client.ended.contains(&replay) && durable_records(client, &live).len() == durable_records(client, &replay).len() && durable_records(client, &follow).len() == durable_records(client, &replay).len()).await;
        let sequence = durable_records(&client, &replay);
        until(&mut client, |client| [&live, &global_live].iter().all(|subscription| {
            let ephemerals = records(client, subscription).iter().filter(|record| record.durable.is_none()).map(|record| v5::PublicEvent::decode(record.event.payload.as_slice()).unwrap().kind.unwrap()).collect::<Vec<_>>();
            use v5::public_event::Kind;
            ephemerals.iter().any(|event| matches!(event, Kind::SessionUsageUpdated(_)))
                && ephemerals.iter().any(|event| matches!(event, Kind::SessionDiagnosticsUpdated(value) if value.data.diagnostics.generation_speed.is_some()))
        })).await;
        for subscription in [&live, &global_live] {
            let live_records = records(&client, subscription);
            let ephemerals = live_records.iter().filter(|record| record.durable.is_none()).map(|record| v5::PublicEvent::decode(record.event.payload.as_slice()).unwrap().kind.unwrap()).collect::<Vec<_>>();
            use v5::public_event::Kind;
            assert!(ephemerals.iter().any(|event| matches!(event, Kind::SessionTextDelta(value) if units(&value.data.delta) == "Answer" && value.data.ordinal == 0 && units(&value.data.session_id) == id)));
            assert!(ephemerals.iter().any(|event| matches!(event, Kind::SessionReasoningDelta(value) if units(&value.data.delta) == "Think" && value.data.ordinal == 0)));
            assert!(ephemerals.iter().any(|event| matches!(event, Kind::SessionUsageUpdated(value) if value.data.tokens.input == 3.0 && value.data.tokens.output == 2.0)));
            assert!(ephemerals.iter().any(|event| matches!(event, Kind::SessionDiagnosticsUpdated(value) if value.data.diagnostics.context.total == 5 && value.data.diagnostics.tokens.uncached_input == 3 && value.data.diagnostics.tokens.output == 2 && !value.data.diagnostics.cache.read_reported)));
            assert!(ephemerals.iter().any(|event| matches!(event, Kind::SessionDiagnosticsUpdated(value) if value.data.diagnostics.context_breakdown.as_ref().is_some_and(|breakdown| breakdown.user > 0) && value.data.diagnostics.generation_speed.as_ref().is_some_and(|speed| speed.recent.items.len() == 1 && speed.recent.items[0].tokens == 2 && speed.recent.items[0].duration_ns > 0 && speed.recent.items[0].tokens_per_second == 2_f64 * 1e9 / speed.recent.items[0].duration_ns as f64 && speed.latest.as_ref() == speed.recent.items.first() && speed.model.as_ref().is_some_and(|model| units(&model.provider_id) == "openai" && units(&model.id) == "gpt-reasoning")))));
            let diagnostics = live_records.iter().position(|record| record.durable.is_none() && matches!(v5::PublicEvent::decode(record.event.payload.as_slice()).unwrap().kind, Some(Kind::SessionDiagnosticsUpdated(_)))).unwrap();
            let step_ended = live_records.iter().position(|record| record.durable.is_some() && matches!(v5::PublicEvent::decode(record.event.payload.as_slice()).unwrap().kind, Some(Kind::SessionStepEnded(_)))).unwrap();
            assert!(diagnostics < step_ended);
        }
        let kinds = sequence.iter().map(|record| {
            let bytes = &record.event.payload;
            let mut tag = 0u64;
            for (shift, byte) in bytes.iter().enumerate() {
                tag |= u64::from(byte & 127) << (shift * 7);
                if byte & 128 == 0 { break; }
            }
            tag >> 3
        }).collect::<Vec<_>>();
        // OpenAI Chat-compatible routes keep reasoning open until the stream settles so
        // late reasoning details join the one replayable part; reasoning ends after text starts.
        assert_eq!(kinds, [15, 22, 14, 23, 30, 16, 35, 33, 36, 34, 31, 78]);
        for sub in [&live, &follow] {
            assert_eq!(durable_records(&client, sub), sequence, "{sub}");
        }
        // Seq 11 is session.provider.request.recorded, internal history that session.log omits.
        assert_eq!(sequence.iter().map(|record| record.durable.as_ref().unwrap().sequence).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12]);
        for record in &sequence {
            assert_eq!(record.durable.as_ref().unwrap().aggregate_id, id);
            match v5::SessionLogItem::decode(record.event.payload.as_slice()).unwrap().kind.unwrap() {
                v5::session_log_item::Kind::Value34(event) => assert_eq!(units(&event.data.text), "Answer"),
                v5::session_log_item::Kind::Value36(event) => assert_eq!(units(&event.data.text), "Think"),
                _ => {},
            }
        }
        let terminal = records(&client, &replay);
        let Some(v5::session_log_item::Kind::Value52(watermark)) = v5::SessionLogItem::decode(terminal.last().unwrap().event.payload.as_slice()).unwrap().kind else { panic!("terminal watermark") };
        assert_eq!(watermark.seq, Some(12));
        let resumed = subscribe(&mut client, id, true, Some(5), false).await;
        until(&mut client, |client| client.ended.contains(&resumed)).await;
        assert_eq!(durable_records(&client, &resumed), sequence[6..]);
        assert!(client.resyncs.is_empty());
        server.shutdown().await.unwrap();
    }).await.unwrap();
}

fn dots_cases(session: &str) -> Vec<(&'static str, String)> {
    let fingerprint = "a".repeat(64);
    let principal = r#"{"ownerID":"owner","deviceID":"device","clientID":"client","grantID":"grant","epoch":"epoch"}"#;
    let target =
        r#"{"profile":"work","dotID":"dot","threadID":"thread","generation":"g1","label":"Dot"}"#;
    let exchange = |extra: &str| {
        format!(
            r#"{{"exchangeID":"ex","sessionID":"$S","targetSessionID":"ses_target","inputID":"msg_task","expectedAttachment":{target},"accountDigest":"digest","fingerprint":"$F","source":{{"requestID":"req","principal":{{"ownerID":"owner","deviceID":"device","clientID":"client"}},"epoch":"epoch"}},"grantID":"grant","scope":{{"rootSessionID":"ses_target"{extra}}}}}"#
        )
    };
    let routine = r#","routine":{"delegation":{"id":"del","revision":2},"taskInputID":"msg_task","instruction":{"operation":"presentation","preferences":{"format":"bullets","detail":"concise"}}}"#;
    let delegated = r#","delegated":{"delegation":{"id":"del","revision":1},"instruction":{"operation":"decision","target":{"kind":"permission","requestID":"per_fixture","fingerprint":"$F"},"reply":"once"}}"#;
    let envelope = |kind: &str| {
        format!(
            r#"{{"coordinator":{{"ownerID":"owner","deviceID":"device","clientID":"client"}},"scope":{{"epoch":"epoch","grantID":"grant"}},"exchangeID":"ex","messageID":"msg_report","kind":"{kind}","origin":"agent","sourceSessionID":"ses_target","replyToMessageID":"msg_task"}}"#
        )
    };
    let delegation_source = r#"{"kind":"dots-delegation","anchorSessionID":"ses_anchor","delegationID":"del","revision":1,"exchangeID":"ex"}"#;
    let client_source = format!(
        r#"{{"kind":"dots-client","anchorSessionID":"ses_anchor","bindingID":"binding","delegationID":"del","revision":1,"exchangeID":"ex","principal":{principal}}}"#
    );
    let native_source = r#"{"kind":"dots-native","profile":"fixture","credentialID":"credential","accountID":"account","accountGeneration":0,"environmentID":"environment","connectionID":"connection","clientID":"client","streamID":"stream","rootSessionID":"ses_anchor","accessRevision":3,"requestID":"request"}"#;
    let settled = |source: &str, target: &str, reply: &str| {
        format!(r#"{{"sessionID":"$S","source":{source},"target":{target},"reply":{reply}}}"#)
    };
    let unreplied = |source: &str, target: &str| {
        format!(r#"{{"sessionID":"$S","source":{source},"target":{target}}}"#)
    };
    let grant = r#"{"id":"delegation","revision":1,"basis":"device","anchorSessionID":"$S","bindingID":"binding","principal":PRINCIPAL,"scope":{"target":"device","operations":["task","decision"]},"expiresAt":9007199254740991,"active":true}"#.replace("PRINCIPAL", principal);
    let permission = r#"{"kind":"permission","requestID":"per_fixture","fingerprint":"$F"}"#;
    let review = r#"{"kind":"review","itemID":"rvw_fixture","fingerprint":"$F"}"#;
    [
        ("session.dots.exchange.created", exchange("")),
        (
            "session.dots.exchange.created",
            exchange(r#","groupID":"grp_fixture","ownerSessionID":"ses_owner""#),
        ),
        ("session.dots.exchange.created", exchange("").replacen("}}", &format!("}}{routine}}}"), 1)),
        ("session.dots.exchange.created", exchange("").replacen("}}", &format!("}}{delegated}}}"), 1)),
        (
            "session.dots.instruction.rejected",
            r#"{"sessionID":"$S","inputID":"msg_task","anchorSessionID":"ses_anchor","exchangeID":"ex","delegationID":"del","reason":"delegation_invalid"}"#.into(),
        ),
        (
            "session.dots.report.recorded",
            format!(
                r#"{{"sessionID":"$S","deliveryID":"delivery","messageID":"msg_report","text":"done","envelope":{},"callID":"call_report"}}"#,
                envelope("decision_request")
            ),
        ),
        (
            "session.tool.invocation-settled",
            r#"{"sessionID":"$S","assistantMessageID":"msg_wire_events","callID":"call_outer","invocation":{"id":"leaf_1","index":0,"name":"read","tool":"read","status":"completed"}}"#.into(),
        ),
        (
            "session.tool.invocation-settled",
            r#"{"sessionID":"$S","assistantMessageID":"msg_wire_events","callID":"call_outer","invocation":{"id":"leaf_2","index":4,"name":"shell","tool":"shell","status":"error","input":{"command":"false"},"structured":{"exit":1,"lines":[null,false,"x"]}}}"#.into(),
        ),
        ("session.dots.access.changed", r#"{"sessionID":"$S","enabled":true,"revision":7}"#.into()),
        (
            "session.dots.binding.bound",
            format!(r#"{{"sessionID":"$S","binding":{{"id":"binding","target":{target},"accountDigest":"digest"}}}}"#),
        ),
        ("session.dots.binding.unbound", r#"{"sessionID":"$S","bindingID":"binding"}"#.into()),
        (
            "session.dots.device-delegation.created",
            format!(r#"{{"sessionID":"$S","exchangeID":"exchange","fingerprint":"$F","grant":{grant}}}"#),
        ),
        (
            "session.dots.device-delegation.revoked",
            format!(r#"{{"sessionID":"$S","exchangeID":"exchange","fingerprint":"$F","delegationID":"delegation","revision":2,"principal":{principal}}}"#),
        ),
        ("session.dots.decision.settled", settled(delegation_source, permission, r#""once""#)),
        ("session.dots.decision.settled", settled(&client_source, r#"{"kind":"guardrail","requestID":"grq_fixture","fingerprint":"$F"}"#, r#""reject""#)),
        ("session.dots.decision.settled", unreplied(native_source, review)),
        ("session.dots.decision.settled", unreplied(native_source, r#"{"kind":"form","formID":"frm_fixture","fingerprint":"$F"}"#)),
        ("session.dots.decision.settled", unreplied(&client_source, r#"{"kind":"question","requestID":"que_fixture","fingerprint":"$F"}"#)),
        ("session.dots.decision.settled", unreplied(delegation_source, r#"{"kind":"subagent_question","questionID":"qst_fixture","fingerprint":"$F"}"#)),
    ]
    .into_iter()
    .map(|(kind, data)| (kind, data.replace("$S", session).replace("$F", &fingerprint)))
    .collect()
}

fn dots_entry(index: usize, session: &str, kind: &str, data: &str) -> Entry {
    let event = session_event::DurableEvent::decode(
        &parse_json(&format!(
            r#"{{"id":"evt_wire_dots_{index}","created":42,"type":"{kind}","durable":{{"aggregateID":"{session}","seq":{index},"version":1}},"data":{data}}}"#
        ))
        .unwrap(),
    )
    .unwrap_or_else(|error| panic!("{kind}: {error:?}"));
    Entry {
        seq: index as i64,
        version: 1,
        event,
    }
}

fn canonical(value: Domain) -> Domain {
    match value {
        Domain::List(items) => Domain::List(items.into_iter().map(canonical).collect()),
        Domain::Object(entries) => {
            let mut entries = entries
                .into_iter()
                .map(|(key, value)| (key, canonical(value)))
                .collect::<Vec<_>>();
            entries.sort_by(|left, right| left.0.cmp(&right.0));
            Domain::Object(entries)
        }
        other => other,
    }
}

#[test]
fn pending_controls_and_guardrail_closures_keep_their_durable_wire_fields() {
    for (kind, data, branch) in [
        (
            "session.input.withdrawn",
            r#"{"sessionID":"ses_controls","inputID":"msg_control"}"#,
            73,
        ),
        (
            "session.input.steered",
            r#"{"sessionID":"ses_controls","inputID":"msg_control"}"#,
            74,
        ),
        (
            "session.guardrail.decided",
            r#"{"sessionID":"ses_controls","reviewSessionID":"ses_controls","requestID":"grq_control","reply":"reject","ruleIDs":[],"reason":"cancelled"}"#,
            1,
        ),
        (
            "session.guardrail.decided",
            r#"{"sessionID":"ses_controls","reviewSessionID":"ses_controls","requestID":"grq_control","reply":"reject","ruleIDs":[],"reason":"expired"}"#,
            2,
        ),
    ] {
        let entry = dots_entry(1, "ses_controls", kind, data);
        let record = log::record(
            &entry,
            &session::Id::new("ses_controls").unwrap(),
            &"source-controls".into(),
        )
        .unwrap();
        match record.item.kind.unwrap() {
            v5::session_log_item::Kind::Value73(item) => {
                assert_eq!(branch, 73);
                assert_eq!(units(&item.data.session_id), "ses_controls");
                assert_eq!(units(&item.data.input_id), "msg_control");
            }
            v5::session_log_item::Kind::Value74(item) => {
                assert_eq!(branch, 74);
                assert_eq!(units(&item.data.session_id), "ses_controls");
                assert_eq!(units(&item.data.input_id), "msg_control");
            }
            v5::session_log_item::Kind::Value55(item) => assert_eq!(item.data.reason, Some(branch)),
            kind => panic!("unexpected projection: {kind:?}"),
        }
    }
}

fn projected_data(entry: &Entry, session: &str) -> (u32, String, Vec<u8>) {
    use v5::session_log_item::Kind;
    let record = log::record(
        entry,
        &session::Id::new(session).unwrap(),
        &LosslessString::from("source-epoch-test"),
    )
    .unwrap_or_else(|error| panic!("{:?}: {error:?}", entry.event.0.event_type));
    macro_rules! data {
        ($branch:literal, $item:ident, $data:ident) => {
            ($branch, v5::$data::full_name(), $item.data.encode_to_vec())
        };
    }
    match record.item.kind.expect("projected branch") {
        Kind::Value24(item) => data!(24, item, SessionLogItemValue24Data),
        Kind::Value63(item) => data!(63, item, SessionLogItemValue63Data),
        Kind::Value64(item) => data!(64, item, SessionLogItemValue64Data),
        Kind::Value65(item) => data!(65, item, SessionLogItemValue65Data),
        Kind::Value66(item) => data!(66, item, SessionLogItemValue66Data),
        Kind::Value67(item) => data!(67, item, SessionLogItemValue67Data),
        Kind::Value68(item) => data!(68, item, SessionLogItemValue68Data),
        Kind::Value69(item) => data!(69, item, SessionLogItemValue69Data),
        Kind::Value70(item) => data!(70, item, SessionLogItemValue70Data),
        Kind::Value71(item) => data!(71, item, SessionLogItemValue71Data),
        Kind::Value72(item) => data!(72, item, SessionLogItemValue72Data),
        Kind::Value77(item) => data!(77, item, SessionLogItemValue77Data),
        other => panic!("unexpected branch {other:?}"),
    }
}

#[test]
fn context_occupancy_round_trips_through_existing_wire_metadata() {
    for (kind, settlement) in [
        ("session.step.ended", r#""finish":"stop""#),
        (
            "session.step.failed",
            r#""error":{"type":"stream","message":"failure"}"#,
        ),
    ] {
        let event = format!(
            r#"{{"sessionID":"ses_context","assistantMessageID":"msg_context",{settlement},"cost":0,"tokens":{{"input":100,"output":2,"reasoning":0,"cache":{{"read":0,"write":0}}}},"contextLimit":100,"contextUsed":0}}"#
        );
        let entry = dots_entry(1, "ses_context", kind, &event);
        let record = log::record(
            &entry,
            &session::Id::new("ses_context").unwrap(),
            &"source-context".into(),
        )
        .unwrap();
        let decoded = decode_strict::<v5::SessionLogItem>(&record.item.encode_to_vec()).unwrap();
        let (key, value) = match decoded.kind.unwrap() {
            v5::session_log_item::Kind::Value31(item) => {
                let [entry] = item.metadata.unwrap().entries.try_into().unwrap();
                (entry.key, entry.value)
            }
            v5::session_log_item::Kind::Value32(item) => {
                let [entry] = item.metadata.unwrap().entries.try_into().unwrap();
                (entry.key, entry.value)
            }
            _ => panic!("expected terminal step"),
        };
        assert_eq!(units(&key), "ycoding.contextUsed");
        assert_eq!(value, convert::json_to_value(&JsonValue::Number(0.0)));
    }
    let assistant = session_message::Info::decode(&parse_json(r#"{"id":"msg_context","type":"assistant","agent":"build","model":{"providerID":"antigravity","id":"gemini-4-neon"},"time":{"created":1,"completed":2},"content":[],"diagnostics":{"contextLimit":100,"contextUsed":0}}"#).unwrap()).unwrap();
    let wire = message::message(&assistant).unwrap().encode_to_vec();
    let decoded = decode_strict::<v5::SessionMessageInfo>(&wire).unwrap();
    let Some(v5::session_message_info::Kind::Value8(assistant)) = decoded.kind else {
        panic!("expected assistant");
    };
    let [entry] = assistant.metadata.unwrap().entries.try_into().unwrap();
    assert_eq!(units(&entry.key), "ycoding.contextUsed");
    assert_eq!(entry.value, convert::json_to_value(&JsonValue::Number(0.0)));
}

#[test]
fn an_undo_report_and_a_failed_capture_reason_reach_the_wire() {
    let reason = "snapshots are turned off";
    let id = session::Id::new("ses_undo").unwrap();
    let record = |kind: &str, data: &str| {
        let record = log::record(
            &dots_entry(1, "ses_undo", kind, data),
            &id,
            &"source".into(),
        );
        decode_strict::<v5::SessionLogItem>(&record.unwrap().item.encode_to_vec())
            .unwrap()
            .kind
            .unwrap()
    };

    let revert = session_revert::Revert {
        message_id: session_message::Id::new("msg_undo").unwrap(),
        snapshot: None,
        files: Some(Vec::new()),
        skipped: Some(vec![session_revert::Skipped {
            file: "big.bin".into(),
            reason: reason.into(),
        }]),
    };
    let staged = ObjectEncoder::new()
        .field("sessionID", &id)
        .field("revert", &revert)
        .finish();
    let v5::session_log_item::Kind::Value49(item) =
        record("session.revert.staged", &stringify_json(&staged))
    else {
        panic!("expected a staged revert");
    };
    let [kept] = item.data.revert.skipped.unwrap().items.try_into().unwrap();
    assert_eq!(units(&kept.file), "big.bin");
    assert_eq!(units(&kept.reason), reason);

    let ended = format!(
        r#"{{"sessionID":"ses_undo","assistantMessageID":"msg_reply","finish":"stop","cost":0,"tokens":{{"input":1,"output":1,"reasoning":0,"cache":{{"read":0,"write":0}}}},"snapshotUnavailable":"{reason}"}}"#
    );
    let v5::session_log_item::Kind::Value31(item) = record("session.step.ended", &ended) else {
        panic!("expected an ended step");
    };
    assert_eq!(units(&item.data.snapshot_unavailable.unwrap()), reason);

    let reply = session_message::Info::decode(&parse_json(&format!(r#"{{"id":"msg_reply","type":"assistant","agent":"build","model":{{"providerID":"local","id":"test"}},"time":{{"created":1}},"content":[],"snapshot":{{"unavailable":"{reason}"}}}}"#)).unwrap()).unwrap();
    let wire = message::message(&reply).unwrap().encode_to_vec();
    let Some(v5::session_message_info::Kind::Value8(reply)) =
        decode_strict::<v5::SessionMessageInfo>(&wire).unwrap().kind
    else {
        panic!("expected assistant");
    };
    assert_eq!(units(&reply.snapshot.unwrap().unavailable.unwrap()), reason);
}

#[test]
fn recall_activation_correlation_round_trips_in_the_durable_wire_event() {
    let legacy = r#"{"kind":"skill","id":"legacy","stage":"restored","method":"cue","reason":"matched","source":{"id":"legacy","revision":"r1"}}"#;
    let correlated = r#"{"kind":"skill","id":"fixture","stage":"injected","method":"cue","reason":"matched","source":{"id":"fixture","revision":"r1"},"activationMessageID":"msg_recalled_skill"}"#;
    let memory = r#"{"kind":"memory","id":"memory","stage":"injected","method":"cue","reason":"matched","source":{"id":"memory","revision":"r1"}}"#;
    for items in [legacy.to_owned(), format!("{legacy},{correlated},{memory}")] {
        let data = format!(
            r#"{{"sessionID":"ses_recall","key":"fixture","trigger":"cue","methods":["cue"],"outcome":"injected","items":[{items}],"elapsedMs":0,"injectedTokens":1}}"#
        );
        let entry = dots_entry(1, "ses_recall", "session.recall.recorded", &data);
        let (branch, name, bytes) = projected_data(&entry, "ses_recall");
        assert_eq!(branch, 77);
        let input = parse_json(&data).unwrap();
        assert_eq!(
            canonical(domain_json::decode(&name, &bytes).unwrap()),
            canonical(convert::json_domain(&input)),
        );
    }
}

#[test]
fn dots_and_invocation_events_project_every_source_variant_to_their_log_branch_without_loss() {
    let branches = [
        ("session.dots.exchange.created", 63),
        ("session.dots.instruction.rejected", 64),
        ("session.dots.report.recorded", 65),
        ("session.tool.invocation-settled", 66),
        ("session.dots.access.changed", 67),
        ("session.dots.binding.bound", 68),
        ("session.dots.binding.unbound", 69),
        ("session.dots.device-delegation.created", 70),
        ("session.dots.device-delegation.revoked", 71),
        ("session.dots.decision.settled", 72),
    ];
    let cases = dots_cases(SESSION);
    for (kind, _) in branches {
        assert!(cases.iter().any(|(name, _)| *name == kind), "{kind}");
    }
    for (index, (kind, data)) in cases.iter().enumerate() {
        let entry = dots_entry(index, SESSION, kind, data);
        let (branch, name, bytes) = projected_data(&entry, SESSION);
        assert_eq!(
            branch,
            branches.iter().find(|item| item.0 == *kind).unwrap().1,
            "{kind}"
        );
        assert_eq!(
            canonical(domain_json::decode(&name, &bytes).unwrap()),
            canonical(convert::json_domain(&entry.event.0.data.encode())),
            "{kind}/{index}"
        );
    }
}

fn without(entry: &mut Entry, key: &str) {
    let mut rebuilt = JsonObject::new();
    for (name, value) in entry.event.0.data.0.iter() {
        if name.as_str() != Some(key) {
            rebuilt.insert(name.clone(), value.clone());
        }
    }
    entry.event.0.data.0 = rebuilt;
}

fn within(entry: &mut Entry, outer: &str, key: &str, value: JsonValue) {
    let JsonValue::Object(mut inner) = entry.event.0.data.0.get(&outer.into()).unwrap().clone()
    else {
        panic!("{outer} must be an object")
    };
    inner.insert(key.into(), value);
    entry
        .event
        .0
        .data
        .0
        .insert(outer.into(), JsonValue::Object(inner));
}

#[test]
fn dots_and_invocation_events_reject_unmodeled_fields_and_values_instead_of_filtering_them() {
    let id = session::Id::new(SESSION).unwrap();
    let epoch = LosslessString::from("source-epoch-test");
    let cases = dots_cases(SESSION);
    let mutate = |kind: &str, change: &dyn Fn(&mut Entry)| {
        let index = cases.iter().position(|(name, _)| *name == kind).unwrap();
        let mut entry = dots_entry(index, SESSION, kind, &cases[index].1);
        assert!(log::record(&entry, &id, &epoch).is_ok(), "{kind}");
        change(&mut entry);
        assert!(log::record(&entry, &id, &epoch).is_err(), "{kind}");
    };
    for (kind, _) in &cases {
        if *kind != "session.tool.invocation-settled" {
            mutate(kind, &|entry| {
                entry
                    .event
                    .0
                    .data
                    .0
                    .insert("unmodeled".into(), JsonValue::Bool(true));
            });
        }
    }
    mutate("session.dots.instruction.rejected", &|entry| {
        entry
            .event
            .0
            .data
            .0
            .insert("reason".into(), JsonValue::String("other".into()));
    });
    mutate("session.dots.decision.settled", &|entry| {
        entry
            .event
            .0
            .data
            .0
            .insert("reply".into(), JsonValue::String("later".into()));
    });
    mutate("session.tool.invocation-settled", &|entry| {
        within(
            entry,
            "invocation",
            "status",
            JsonValue::String("pending".into()),
        );
    });
    mutate("session.tool.invocation-settled", &|entry| {
        within(entry, "invocation", "index", JsonValue::Number(-1.0));
    });
    mutate("session.tool.invocation-settled", &|entry| {
        without(entry, "callID");
    });
    mutate("session.dots.access.changed", &|entry| {
        without(entry, "revision");
    });
    mutate("session.dots.device-delegation.created", &|entry| {
        within(entry, "grant", "revision", JsonValue::Number(0.0));
    });
}

#[compio::test]
async fn dots_and_invocation_events_reach_both_wire_operations_instead_of_closing_the_stream() {
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        let id = "ses_wire_dots";
        seed(id).await;
        let entries = dots_cases(id)
            .into_iter()
            .enumerate()
            .map(|(index, (kind, data))| dots_entry(index, id, kind, &data))
            .collect::<Vec<_>>();
        let epoch = LosslessString::from("source-epoch-test");
        let expected = entries
            .iter()
            .map(|entry| {
                log::record(entry, &session::Id::new(id).unwrap(), &epoch)
                    .unwrap()
                    .item
                    .encode_to_vec()
            })
            .collect::<Vec<_>>();
        let server = start(
            support::services(LocalAuth::disabled(), true),
            standard().unwrap(),
        )
        .await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let live = subscribe(&mut client, id, false, None, true).await;
        for (index, entry) in entries.iter().enumerate() {
            append(NewEvent {
                id: format!("evt_wire_dots_{index}").as_str().into(),
                aggregate_id: id.into(),
                created: 42,
                type_: format!(
                    "{}.{}",
                    entry.event.0.event_type.as_str().unwrap(),
                    entry.version
                )
                .as_str()
                .into(),
                data: entry.event.0.data.encode(),
            })
            .await;
        }
        let replay = subscribe(&mut client, id, true, None, false).await;
        until(&mut client, |client| {
            client.ended.contains(&replay) && durable_records(client, &live).len() >= entries.len()
        })
        .await;
        assert!(client.close.is_none(), "stream closed: {:?}", client.close);
        for sub in [&live, &replay] {
            let records = durable_records(&client, sub);
            assert_eq!(records.len(), entries.len(), "{sub}");
            for (index, (record, payload)) in records.iter().zip(expected.iter()).enumerate() {
                assert_eq!(record.event.type_name, v5::SessionLogItem::full_name());
                assert_eq!(record.event.payload, *payload, "{sub}/{index}");
                assert_eq!(record.event_id, format!("evt_wire_dots_{index}"));
                assert_eq!(record.durable.as_ref().unwrap().sequence, index as u64);
            }
        }
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

fn created_entry(session: &str, data: &str) -> Entry {
    let event = session_event::DurableEvent::decode(
        &parse_json(&format!(
            r#"{{"id":"evt_wire_created","created":42,"type":"session.created","durable":{{"aggregateID":"{session}","seq":0,"version":2}},"data":{data}}}"#
        ))
        .unwrap(),
    )
    .unwrap();
    Entry {
        seq: 0,
        version: 2,
        event,
    }
}

#[test]
fn session_created_omitting_scope_defaults_to_bound() {
    let id = session::Id::new(SESSION).unwrap();
    let epoch = LosslessString::from("source-epoch-test");
    let mut entry = created_entry(
        SESSION,
        r#"{"sessionID":"ses_wire_events","projectID":"prj_one","location":{"directory":"/project"},"parentID":"ses_parent","agent":"btw","title":"Side chat","created":42}"#,
    );
    without(&mut entry, "scope");
    let record = log::record(&entry, &id, &epoch).expect("missing scope must default to bound");
    let decoded = decode_strict::<v5::SessionLogItem>(&record.item.encode_to_vec()).unwrap();
    let Some(v5::session_log_item::Kind::Value1(created)) = decoded.kind else {
        panic!("expected session.created");
    };
    assert_eq!(created.data.scope, 1);

    let standalone = created_entry(
        SESSION,
        r#"{"sessionID":"ses_wire_events","projectID":"prj_one","scope":"standalone","location":{"directory":"/project"},"title":"Standalone","created":42}"#,
    );
    let standalone_record = log::record(&standalone, &id, &epoch).unwrap();
    let Some(v5::session_log_item::Kind::Value1(standalone_created)) = standalone_record.item.kind
    else {
        panic!("expected session.created");
    };
    assert_eq!(standalone_created.data.scope, 2);

    let mut invalid = entry.clone();
    invalid
        .event
        .0
        .data
        .0
        .insert("scope".into(), JsonValue::String("unknown".into()));
    assert!(log::record(&invalid, &id, &epoch).is_err());
}

#[test]
fn task_pause_and_unpause_round_trip_from_the_domain_encoder() {
    use ycoding_core::ycoding_schema::session_orchestration::Change;
    for change in [Change::Paused, Change::Unpaused] {
        let data = ObjectEncoder::new()
            .field("sessionID", SESSION)
            .field("change", &change)
            .finish();
        let event = session_event::DurableEvent::decode(&parse_json(&format!(
            r#"{{"id":"evt_paused","created":42,"type":"session.task.updated","durable":{{"aggregateID":"{SESSION}","seq":1,"version":2}},"data":{}}}"#,
            stringify_json(&data)
        )).unwrap()).unwrap();
        let entry = Entry {
            event,
            seq: 1,
            version: 2,
        };
        let (branch, name, bytes) = projected_data(&entry, SESSION);
        assert_eq!(branch, 24);
        assert_eq!(
            canonical(domain_json::decode(&name, &bytes).unwrap()),
            canonical(convert::json_domain(&data))
        );
    }
}

#[test]
fn task_updated_encodes_modern_and_legacy_launched_sources_and_supervising() {
    use v5::session_log_item::Kind;
    use v5::session_log_item_value24_data_change::Kind as ChangeKind;

    let id = session::Id::new(SESSION).unwrap();
    let epoch = LosslessString::from("source-epoch-test");
    let base = r#""type":"launched","parentID":"ses_parent","inputID":"msg_input","description":"Investigate","agent":"explore","model":{"providerID":"openai","id":"gpt-5"},"promptDigest":"digest","background":true,"delivery":"steer""#;

    for (label, extra, expected_message, expected_call) in [
        (
            "modern tool source",
            r#","source":{"type":"tool","messageID":"msg_parent","callID":"call_modern"},"invocationID":"inv_modern""#,
            "msg_parent",
            "call_modern",
        ),
        (
            "modern external source",
            r#","source":{"type":"external","invocationID":"inv_external"},"invocationID":"inv_external""#,
            "inv_external",
            "inv_external",
        ),
        (
            "legacy fields",
            r#","parentAssistantMessageID":"msg_legacy","toolCallID":"call_legacy""#,
            "msg_legacy",
            "call_legacy",
        ),
    ] {
        let data = format!(r#"{{"sessionID":"{SESSION}","change":{{{base}{extra}}}}}"#);
        let entry = dots_entry(1, SESSION, "session.task.updated", &data);
        let record =
            log::record(&entry, &id, &epoch).unwrap_or_else(|error| panic!("{label}: {error:?}"));
        let decoded = decode_strict::<v5::SessionLogItem>(&record.item.encode_to_vec()).unwrap();
        let Some(Kind::Value24(item)) = decoded.kind else {
            panic!("{label}: expected session.task.updated");
        };
        let Some(ChangeKind::Value1(launched)) = item.data.change.kind else {
            panic!("{label}: expected launched change");
        };
        assert_eq!(
            units(&launched.parent_assistant_message_id),
            expected_message,
            "{label}"
        );
        assert_eq!(units(&launched.tool_call_id), expected_call, "{label}");
    }

    let mut bad_source = dots_entry(
        1,
        SESSION,
        "session.task.updated",
        &format!(
            r#"{{"sessionID":"{SESSION}","change":{{{base},"source":{{"type":"tool","messageID":"msg_parent","callID":"call_modern"}},"invocationID":"inv_modern"}}}}"#
        ),
    );
    within(
        &mut bad_source,
        "change",
        "source",
        parse_json(r#"{"type":"unknown"}"#).unwrap(),
    );
    assert!(log::record(&bad_source, &id, &epoch).is_err());

    let supervising = dots_entry(
        2,
        SESSION,
        "session.task.updated",
        &format!(r#"{{"sessionID":"{SESSION}","change":{{"type":"supervising"}}}}"#),
    );
    let record = log::record(&supervising, &id, &epoch).expect("supervising must encode");
    let decoded = decode_strict::<v5::SessionLogItem>(&record.item.encode_to_vec()).unwrap();
    let Some(Kind::Value24(item)) = decoded.kind else {
        panic!("expected session.task.updated");
    };
    assert_eq!(
        item.data.change.kind,
        Some(ChangeKind::Value14(
            v5::SessionLogItemValue24DataChangeValue14 { r#type: 1 }
        ))
    );
}

#[test]
fn guardrail_and_permission_sources_encode_tool_legacy_and_external_forms() {
    use v5::session_log_item::Kind;

    let id = session::Id::new(SESSION).unwrap();
    let epoch = LosslessString::from("source-epoch-test");

    for (label, source_json, expected_message, expected_call) in [
        (
            "tool",
            r#"{"type":"tool","messageID":"msg_tool","callID":"call_tool"}"#,
            "msg_tool",
            "call_tool",
        ),
        (
            "legacy",
            r#"{"messageID":"msg_legacy","callID":"call_legacy"}"#,
            "msg_legacy",
            "call_legacy",
        ),
        (
            "external",
            r#"{"type":"external","invocationID":"inv_ext"}"#,
            "inv_ext",
            "inv_ext",
        ),
    ] {
        for (kind, data) in [
            (
                "session.guardrail.dismissed",
                format!(
                    r#"{{"sessionID":"{SESSION}","reviewSessionID":"ses_child","ruleID":"standard.review.outside-repository","confidence":0.95,"source":{source_json}}}"#
                ),
            ),
            (
                "session.guardrail.escalated",
                format!(
                    r#"{{"sessionID":"{SESSION}","requestID":"grq_one","source":{source_json}}}"#
                ),
            ),
            (
                "session.guardrail.decided",
                format!(
                    r#"{{"sessionID":"{SESSION}","reviewSessionID":"ses_child","requestID":"grq_one","reply":"once","source":{source_json}}}"#
                ),
            ),
            (
                "session.permission.assessed",
                format!(
                    r#"{{"sessionID":"{SESSION}","requestID":"per_one","outcome":"allow","via":"baseline","source":{source_json}}}"#
                ),
            ),
        ] {
            let entry = dots_entry(1, SESSION, kind, &data);
            let record = log::record(&entry, &id, &epoch)
                .unwrap_or_else(|error| panic!("{kind}/{label}: {error:?}"));
            let decoded =
                decode_strict::<v5::SessionLogItem>(&record.item.encode_to_vec()).unwrap();
            let source = match decoded.kind.unwrap() {
                Kind::Value53(item) => item.data.source.unwrap(),
                Kind::Value54(item) => item.data.source.unwrap(),
                Kind::Value55(item) => item.data.source.unwrap(),
                Kind::Value62(item) => item.data.source.unwrap(),
                other => panic!("{kind}/{label}: unexpected {other:?}"),
            };
            assert_eq!(
                units(&source.message_id),
                expected_message,
                "{kind}/{label}"
            );
            assert_eq!(units(&source.call_id), expected_call, "{kind}/{label}");
        }
    }

    let mut invalid = dots_entry(
        1,
        SESSION,
        "session.guardrail.escalated",
        &format!(r#"{{"sessionID":"{SESSION}","requestID":"grq_one"}}"#),
    );
    invalid.event.0.data.0.insert(
        "source".into(),
        parse_json(r#"{"type":"external","invocationID":""}"#).unwrap(),
    );
    assert!(log::record(&invalid, &id, &epoch).is_err());
}

#[compio::test]
async fn subagent_and_btw_session_logs_hydrate_to_synced_without_closing_the_connection() {
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        let subagent = "ses_subagent_reconnect";
        let btw = "ses_btw_reconnect";
        seed(subagent).await;
        seed(btw).await;

        append(NewEvent {
            id: "evt_sub_created".into(),
            aggregate_id: subagent.into(),
            created: 10,
            type_: "session.created.2".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{subagent}","projectID":"prj_one","location":{{"directory":"/project"}},"parentID":"ses_parent","agent":"explore","title":"Subagent task","created":10}}"#
            ))
            .unwrap(),
        })
        .await;
        append(NewEvent {
            id: "evt_sub_launched".into(),
            aggregate_id: subagent.into(),
            created: 11,
            type_: "session.task.updated.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{subagent}","change":{{"type":"launched","parentID":"ses_parent","source":{{"type":"tool","messageID":"msg_parent","callID":"call_sub"}},"invocationID":"inv_sub","inputID":"msg_sub_input","description":"Subagent task","agent":"explore","model":{{"providerID":"openai","id":"gpt-5"}},"promptDigest":"digest","background":true,"delivery":"steer"}}}}"#
            ))
            .unwrap(),
        })
        .await;
        append(NewEvent {
            id: "evt_sub_supervising".into(),
            aggregate_id: subagent.into(),
            created: 12,
            type_: "session.task.updated.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{subagent}","change":{{"type":"supervising"}}}}"#
            ))
            .unwrap(),
        })
        .await;
        append(NewEvent {
            id: "evt_sub_guardrail".into(),
            aggregate_id: subagent.into(),
            created: 13,
            type_: "session.guardrail.escalated.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{subagent}","requestID":"grq_sub","source":{{"type":"external","invocationID":"inv_ext"}}}}"#
            ))
            .unwrap(),
        })
        .await;

        append(NewEvent {
            id: "evt_btw_created".into(),
            aggregate_id: btw.into(),
            created: 20,
            type_: "session.created.2".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{btw}","projectID":"prj_one","location":{{"directory":"/project"}},"parentID":"ses_parent","agent":"btw","title":"Side chat","created":20}}"#
            ))
            .unwrap(),
        })
        .await;
        append(NewEvent {
            id: "evt_btw_admitted".into(),
            aggregate_id: btw.into(),
            created: 21,
            type_: "session.input.admitted.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{btw}","inputID":"msg_btw_1","input":{{"type":"user","data":{{"text":"Quick question"}},"delivery":"steer"}}}}"#
            ))
            .unwrap(),
        })
        .await;

        let server = start(
            support::services(LocalAuth::disabled(), true),
            standard().unwrap(),
        )
        .await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();

        let subagent_live = subscribe(&mut client, subagent, false, None, true).await;
        let subagent_replay = subscribe(&mut client, subagent, true, None, false).await;
        let btw_replay = subscribe(&mut client, btw, true, None, false).await;

        until(&mut client, |client| {
            client.ended.contains(&subagent_replay) && client.ended.contains(&btw_replay)
        })
        .await;
        assert!(client.close.is_none(), "stream closed: {:?}", client.close);

        let subagent_records = durable_records(&client, &subagent_replay);
        assert_eq!(subagent_records.len(), 4);
        let subagent_terminal = records(&client, &subagent_replay);
        let Some(v5::session_log_item::Kind::Value52(subagent_synced)) =
            v5::SessionLogItem::decode(subagent_terminal.last().unwrap().event.payload.as_slice())
                .unwrap()
                .kind
        else {
            panic!("missing subagent synced marker");
        };
        assert_eq!(subagent_synced.seq, Some(3));

        let btw_records = durable_records(&client, &btw_replay);
        assert_eq!(btw_records.len(), 2);
        let btw_terminal = records(&client, &btw_replay);
        let Some(v5::session_log_item::Kind::Value52(btw_synced)) =
            v5::SessionLogItem::decode(btw_terminal.last().unwrap().event.payload.as_slice())
                .unwrap()
                .kind
        else {
            panic!("missing btw synced marker");
        };
        assert_eq!(btw_synced.seq, Some(1));

        append(NewEvent {
            id: "evt_sub_live_supervising".into(),
            aggregate_id: subagent.into(),
            created: 14,
            type_: "session.task.updated.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{subagent}","change":{{"type":"supervising"}}}}"#
            ))
            .unwrap(),
        })
        .await;
        until(&mut client, |client| {
            !durable_records(client, &subagent_live).is_empty()
        })
        .await;
        assert!(client.close.is_none(), "live stream closed: {:?}", client.close);

        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn provider_executed_acp_tool_lifecycle_keeps_state_results_and_failures_on_the_wire() {
    let session = "ses_acp_tools";
    let cases = [
        (
            "session.tool.called",
            r#"{"sessionID":"ses_acp_tools","assistantMessageID":"msg_acp","callID":"acp-read","input":{"path":"src/main.rs"},"executed":true,"state":{"title":"Read src/main.rs","kind":"read","locations":[{"path":"src/main.rs","line":1}]}}"#,
        ),
        (
            "session.tool.success",
            r#"{"sessionID":"ses_acp_tools","assistantMessageID":"msg_acp","callID":"acp-read","executed":true,"structured":{"lines":1,"sessions":["sub-ses-1"]},"content":[{"type":"text","text":"fn main() {}"}],"result":{"type":"text","value":"fn main() {}"}}"#,
        ),
        (
            "session.tool.failed",
            r#"{"sessionID":"ses_acp_tools","assistantMessageID":"msg_acp","callID":"acp-cmd","executed":true,"error":{"type":"tool.execution","message":"command exited with status 1"},"result":{"message":"command exited with status 1","exit":1}}"#,
        ),
    ];
    for (index, (kind, data)) in cases.into_iter().enumerate() {
        let entry = dots_entry(index + 1, session, kind, data);
        let record = log::record(
            &entry,
            &session::Id::new(session).unwrap(),
            &"source-acp".into(),
        )
        .unwrap_or_else(|error| panic!("{kind}: {error:?}"));
        let decoded = decode_strict::<v5::SessionLogItem>(&record.item.encode_to_vec()).unwrap();
        let data = entry.event.0.data.encode();
        let field = |name: &'static str| message::J(&data).field(name).unwrap().0.clone();
        match decoded.kind.unwrap() {
            v5::session_log_item::Kind::Value39(item) => {
                assert_eq!(kind, "session.tool.called");
                assert!(item.data.executed);
                let state = item.data.state.unwrap();
                let JsonValue::Object(expected) = field("state") else {
                    panic!("state object")
                };
                assert_eq!(
                    state
                        .entries
                        .iter()
                        .map(|entry| (units(&entry.key), entry.value.clone()))
                        .collect::<Vec<_>>(),
                    expected
                        .iter()
                        .map(|(key, value)| (key.to_utf8().unwrap(), convert::json_to_value(value)))
                        .collect::<Vec<_>>()
                );
            }
            v5::session_log_item::Kind::Value41(item) => {
                assert_eq!(kind, "session.tool.success");
                assert!(item.data.executed);
                assert_eq!(item.data.content.items.len(), 1);
                assert_eq!(
                    item.data.result,
                    Some(convert::json_to_value(&field("result")))
                );
            }
            v5::session_log_item::Kind::Value42(item) => {
                assert_eq!(kind, "session.tool.failed");
                assert!(item.data.executed);
                assert_eq!(
                    item.data.result,
                    Some(convert::json_to_value(&field("result")))
                );
            }
            other => panic!("unexpected branch {other:?}"),
        }
    }
}

#[test]
fn session_archived_log_record_preserves_optional_removed_from_canonical_encoder() {
    let id = session::Id::new(SESSION).unwrap();
    let epoch = LosslessString::from("source-epoch-test");
    for (seq, event_id, raw_data, expected_removed) in [
        (
            1,
            "evt_wire_archive_regular",
            r#"{"sessionID":"ses_wire_events"}"#,
            None,
        ),
        (
            2,
            "evt_wire_archive_removed",
            r#"{"sessionID":"ses_wire_events","removed":true}"#,
            Some(true),
        ),
    ] {
        let raw = format!(
            r#"{{"id":"{event_id}","created":42,"sourceEpoch":"source-epoch-test","type":"session.archived","durable":{{"aggregateID":"ses_wire_events","seq":{seq},"version":2}},"data":{raw_data}}}"#
        );
        let event = session_event::DurableEvent::decode(&parse_json(&raw).unwrap()).unwrap();
        let entry = Entry {
            seq,
            version: 2,
            event,
        };
        let record = log::record(&entry, &id, &epoch).unwrap();
        let bytes = record.item.encode_to_vec();
        let decoded = decode_strict::<v5::SessionLogItem>(&bytes).unwrap();
        assert_eq!(decoded, record.item);
        let Some(v5::session_log_item::Kind::Value9(item)) = decoded.kind else {
            panic!("expected session.archived log item");
        };
        assert_eq!(units(&item.data.session_id), SESSION);
        assert_eq!(item.data.removed, expected_removed);
    }

    let raw = r#"{"id":"evt_wire_archive_bad","created":42,"sourceEpoch":"source-epoch-test","type":"session.archived","durable":{"aggregateID":"ses_wire_events","seq":3,"version":2},"data":{"sessionID":"ses_wire_events"}}"#;
    let mut entry = Entry {
        seq: 3,
        version: 2,
        event: session_event::DurableEvent::decode(&parse_json(raw).unwrap()).unwrap(),
    };
    entry
        .event
        .0
        .data
        .0
        .insert("removed".into(), JsonValue::String("yes".into()));
    assert!(log::record(&entry, &id, &epoch).is_err());
}

#[test]
fn guardrail_decided_log_record_preserves_optional_decided_by_from_canonical_encoder() {
    use ycoding_core::ycoding_schema::{ObjectEncoder, guardrail};

    let id = session::Id::new(SESSION).unwrap();
    let epoch = LosslessString::from("source-epoch-test");
    for (seq, event_id, decided_by, expected) in [
        (1, "evt_wire_grq_none", None, None),
        (
            2,
            "evt_wire_grq_model",
            Some(guardrail::DecidedBy::DecisionModel),
            Some(1),
        ),
        (
            3,
            "evt_wire_grq_manual",
            Some(guardrail::DecidedBy::Manual),
            Some(2),
        ),
        (
            4,
            "evt_wire_grq_coord",
            Some(guardrail::DecidedBy::Coordinator),
            Some(3),
        ),
    ] {
        let data = ObjectEncoder::new()
            .field("sessionID", &id)
            .field("reviewSessionID", &id)
            .field("requestID", "grq_canonical")
            .field("reply", &guardrail::Reply::Once)
            .optional("decidedBy", &decided_by)
            .finish();
        let envelope = ObjectEncoder::new()
            .field("id", event_id)
            .field("created", &42_f64)
            .field("sourceEpoch", &epoch)
            .field("type", "session.guardrail.decided")
            .field(
                "durable",
                &ObjectEncoder::new()
                    .field("aggregateID", &id)
                    .field("seq", &(seq as f64))
                    .field("version", &1_f64)
                    .finish(),
            )
            .field("data", &data)
            .finish();
        let event = session_event::DurableEvent::decode(&envelope).unwrap();
        let entry = Entry {
            seq,
            version: 1,
            event,
        };
        let record = log::record(&entry, &id, &epoch).unwrap();
        let bytes = record.item.encode_to_vec();
        let decoded = decode_strict::<v5::SessionLogItem>(&bytes).unwrap();
        assert_eq!(decoded, record.item);
        let Some(v5::session_log_item::Kind::Value55(item)) = decoded.kind else {
            panic!("expected session.guardrail.decided log item");
        };
        assert_eq!(units(&item.data.session_id), SESSION);
        assert_eq!(item.data.decided_by, expected);
    }

    let data = ObjectEncoder::new()
        .field("sessionID", &id)
        .field("reviewSessionID", &id)
        .field("requestID", "grq_canonical_bad")
        .field("reply", &guardrail::Reply::Once)
        .finish();
    let envelope = ObjectEncoder::new()
        .field("id", "evt_wire_grq_bad")
        .field("created", &42_f64)
        .field("sourceEpoch", &epoch)
        .field("type", "session.guardrail.decided")
        .field(
            "durable",
            &ObjectEncoder::new()
                .field("aggregateID", &id)
                .field("seq", &5_f64)
                .field("version", &1_f64)
                .finish(),
        )
        .field("data", &data)
        .finish();
    let mut entry = Entry {
        seq: 5,
        version: 1,
        event: session_event::DurableEvent::decode(&envelope).unwrap(),
    };
    entry
        .event
        .0
        .data
        .0
        .insert("decidedBy".into(), JsonValue::String("unknown".into()));
    assert!(log::record(&entry, &id, &epoch).is_err());
}
