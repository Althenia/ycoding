mod support;

use prost::{Message, Name};
use std::time::Duration;
use support::*;
use ycoding_core::exec::timeout;
use ycoding_core::ycoding_schema::{DomainDecode, parse_json, session_message, session_pending};
use ycoding_core::ycoding_store::session::NewEvent;
use ycoding_protocol::v5;
use ycoding_runtime::{LocalAuth, standard};

async fn bounded<F: std::future::Future>(future: F) -> F::Output {
    timeout(Duration::from_secs(60), future)
        .await
        .expect("test exceeded its time bound")
}

fn snapshot_request(session: &str, limit: Option<u64>, before: Option<&str>) -> Vec<u8> {
    snapshot_query(session, limit, before, None)
}

fn snapshot_query(
    session: &str,
    limit: Option<u64>,
    before: Option<&str>,
    known_head: Option<&str>,
) -> Vec<u8> {
    v5::SessionSnapshotRequest {
        params: v5::SessionSnapshotRequestParams {
            session_id: text(session),
        },
        query: v5::SessionSnapshotQuery {
            limit,
            before: before.map(text),
            known_head: known_head.map(text),
            transcript: None,
            ..Default::default()
        },
    }
    .encode_to_vec()
}

fn synthetic_text(info: &v5::SessionMessageInfo) -> String {
    let Some(v5::session_message_info::Kind::Value4(synthetic)) = &info.kind else {
        panic!("expected a synthetic message");
    };
    units(&synthetic.text)
}

async fn snapshot_reply(
    client: &mut Client,
    session: &str,
    limit: Option<u64>,
    before: Option<&str>,
    known_head: Option<&str>,
) -> (v5::SessionProjection, usize) {
    use ycoding_protocol::connection::Outcome;

    let reply = client
        .call(
            "session.snapshot",
            session_scope(session),
            snapshot_query(session, limit, before, known_head),
        )
        .await;
    let bytes = match &reply {
        Outcome::Success { payload, .. } => payload.payload.len(),
        Outcome::BulkSuccess { bytes, .. } => bytes.len(),
        other => panic!("expected snapshot success, got {other:?}"),
    };
    (success::<v5::SessionSnapshotResult>(reply).data, bytes)
}

#[compio::test]
async fn snapshot_limit_one_preserves_instruction_notices_and_backward_wire_coverage() {
    bounded(async {
        let session = "ses_snapshot_instruction_windows";
        insert_session(session, "/project", None).await;
        let update = |suffix: &str, hash: &str, created| NewEvent {
            id: format!("evt_snapshot_instruction_{suffix}").into(),
            aggregate_id: session.into(),
            created,
            type_: "session.instructions.updated.2".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{session}","delta":{{"api/task":"{}"}}}}"#,
                hash.repeat(64)
            ))
            .unwrap(),
        };
        world()
            .core
            .sessions
            .publish(update("initial", "a", 1))
            .await
            .unwrap();
        for (index, hash) in [(1, "b"), (2, "c"), (3, "d")] {
            world()
                .core
                .sessions
                .publish(NewEvent {
                    id: format!("evt_snapshot_message_{index}").into(),
                    aggregate_id: session.into(),
                    created: index * 2,
                    type_: "session.synthetic.1".into(),
                    data: parse_json(&format!(
                        r#"{{"sessionID":"{session}","text":"message {index}"}}"#
                    ))
                    .unwrap(),
                })
                .await
                .unwrap();
            world()
                .core
                .sessions
                .publish(update(&index.to_string(), hash, index * 2 + 1))
                .await
                .unwrap();
        }
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let mut before: Option<String> = None;
        let mut cursors = Vec::new();
        let mut paged = Vec::new();
        for position in (0..6).rev() {
            let page: v5::SessionSnapshotResult = success(
                client
                    .call(
                        "session.snapshot",
                        session_scope(session),
                        snapshot_request(session, Some(1), before.as_deref()),
                    )
                    .await,
            );
            assert_eq!(units(&page.data.source_epoch), "source-epoch-test");
            assert_eq!(units(&page.data.session.id), session);
            assert_eq!(units(&page.data.watermark.aggregate_id), session);
            assert_eq!(page.data.watermark.seq, Some(6));
            assert_eq!(page.data.messages.items.len(), 1);
            let index = position / 2 + 1;
            let id = if position % 2 == 0 {
                let Some(v5::session_message_info::Kind::Value4(message)) =
                    &page.data.messages.items[0].kind
                else {
                    panic!("expected the stored synthetic row");
                };
                assert_eq!(units(&message.id), format!("msg_snapshot_message_{index}"));
                assert_eq!(units(&message.text), format!("message {index}"));
                units(&message.id)
            } else {
                let Some(v5::session_message_info::Kind::Value5(notice)) =
                    &page.data.messages.items[0].kind
                else {
                    panic!("expected the instruction notice");
                };
                assert_eq!(
                    units(&notice.id),
                    format!("msg_snapshot_instruction_{index}")
                );
                assert_eq!(units(&notice.text), "Instructions updated: api/task");
                units(&notice.id)
            };
            paged.insert(0, id);
            before = page.data.before.as_ref().map(units);
            if position > 0 {
                let cursor = before.as_ref().expect("an older row remains");
                assert!(!cursor.is_empty());
                assert!(!cursors.contains(cursor));
                cursors.push(cursor.clone());
            } else {
                assert!(before.is_none());
            }
        }
        assert_eq!(cursors.len(), 5);
        assert_eq!(
            paged,
            [
                "msg_snapshot_message_1",
                "msg_snapshot_instruction_1",
                "msg_snapshot_message_2",
                "msg_snapshot_instruction_2",
                "msg_snapshot_message_3",
                "msg_snapshot_instruction_3",
            ]
        );
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn conditional_snapshot_elides_only_the_matching_newest_window() {
    use ycoding_core::ycoding_schema::{model, provider_request, session as session_type};
    use ycoding_core::ycoding_store::session::{MessageTable, reserve_sequence};

    bounded(Box::pin(async {
        let session = "ses_conditional_head";
        let other = "ses_other_conditional_head";
        for owner in [session, other] {
            insert_session(owner, "/project", None).await;
        }
        let body = "message payload ".repeat(500);
        let data = format!(r#"{{"text":"{body}","time":{{"created":1}}}}"#);
        let messages = [(session, 3), (other, 2)]
            .into_iter()
            .flat_map(|(owner, count)| {
                let data = &data;
                (1..=count).map(move |seq| {
                    message(owner, &format!("msg_{owner}_{seq}"), "synthetic", seq, data)
                })
            })
            .collect::<Vec<_>>();
        world()
            .store
            .submit(move |tx| {
                for row in &messages {
                    MessageTable::insert(tx, row)?;
                }
                for owner in [session, other] {
                    reserve_sequence(tx, &owner.into(), 9)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();

        let mut other_source = services(LocalAuth::disabled(), true);
        other_source.identity.source_epoch = "alternate-source-epoch".into();
        let other_server = start(other_source, standard().unwrap()).await;
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let mut other_client = Client::open(other_server.address(), &[]).await.unwrap();
        let (full, full_bytes) =
            snapshot_reply(&mut client, session, Some(2), None, Some("")).await;
        let token = units(full.head_token.as_ref().unwrap());
        assert!(!token.is_empty());
        assert_eq!(full.head_unchanged, None);
        assert_eq!(full.messages.items.len(), 2);
        assert_eq!(full.watermark.seq, Some(9));
        let cursor = units(full.before.as_ref().unwrap());

        let (hit, hit_bytes) =
            snapshot_reply(&mut client, session, Some(2), None, Some(&token)).await;
        assert_eq!(hit.head_token, full.head_token);
        assert_eq!(hit.head_unchanged, Some(true));
        assert!(hit.messages.items.is_empty());
        assert!(hit.before.is_none());
        assert_eq!(hit.source_epoch, full.source_epoch);
        assert_eq!(hit.session, full.session);
        assert_eq!(hit.watermark, full.watermark);
        assert_eq!(hit.generation_speed, full.generation_speed);
        assert_eq!(hit.prediction, full.prediction);
        println!(
            "conditional snapshot protobuf body bytes: full={full_bytes}, unchanged={hit_bytes}"
        );
        assert!(
            hit_bytes * 4 < full_bytes,
            "hit {hit_bytes}, full {full_bytes}"
        );

        let meter = world().core.generation.start(
            session_type::Id::new(session).unwrap(),
            provider_request::Id::new("prq_conditional_head").unwrap(),
            1,
            model::Ref::decode(&parse_json(r#"{"providerID":"p1","id":"m1"}"#).unwrap()).unwrap(),
            std::sync::Arc::new(|| 1),
        );
        let (live, _) = snapshot_reply(&mut client, session, Some(2), None, Some(&token)).await;
        assert_eq!(live.head_unchanged, Some(true));
        assert!(live.messages.items.is_empty());
        assert_eq!(
            units(&live.generation_speed.unwrap().live.unwrap().request_id),
            "prq_conditional_head"
        );
        drop(meter);

        let (legacy, _) = snapshot_reply(&mut client, session, Some(2), None, None).await;
        let mut comparable = full.clone();
        comparable.head_token = None;
        assert_eq!(legacy, comparable);
        let (unknown, _) =
            snapshot_reply(&mut client, session, Some(2), None, Some("unknown")).await;
        assert_eq!(unknown, full);

        for (owner, limit, expected) in [(session, 1, 1), (other, 2, 2)] {
            let (miss, _) =
                snapshot_reply(&mut client, owner, Some(limit), None, Some(&token)).await;
            assert_ne!(miss.head_token.unwrap(), text(&token));
            assert_eq!(miss.head_unchanged, None);
            assert_eq!(miss.messages.items.len(), expected);
        }
        let (miss, _) =
            snapshot_reply(&mut other_client, session, Some(2), None, Some(&token)).await;
        assert_eq!(units(&miss.source_epoch), "alternate-source-epoch");
        assert_ne!(miss.head_token.unwrap(), text(&token));
        assert_eq!(miss.head_unchanged, None);
        assert_eq!(miss.messages, full.messages);

        let (older, _) =
            snapshot_reply(&mut client, session, Some(2), Some(&cursor), Some(&token)).await;
        assert_eq!(older.messages.items.len(), 1);
        assert!(older.before.is_none());
        assert_eq!(older.head_token, None);
        assert_eq!(older.head_unchanged, None);
        let (wider, _) = snapshot_reply(&mut client, session, Some(101), None, Some(&token)).await;
        assert_eq!(wider.messages.items.len(), 3);
        let wider_token = units(wider.head_token.as_ref().unwrap());
        assert!(!wider_token.is_empty());
        assert_ne!(wider_token, token);
        assert_eq!(wider.head_unchanged, None);
        let (wider_match, _) =
            snapshot_reply(&mut client, session, Some(101), None, Some(&wider_token)).await;
        assert_eq!(wider_match.head_token, wider.head_token);
        assert_eq!(wider_match.head_unchanged, Some(true));
        assert!(wider_match.messages.items.is_empty());
        assert!(wider_match.before.is_none());

        let changed = message(
            session,
            &format!("msg_{session}_3"),
            "synthetic",
            3,
            r#"{"text":"Edited at the same watermark","time":{"created":1}}"#,
        );
        world()
            .store
            .submit(move |tx| MessageTable::put(tx, &changed))
            .unwrap()
            .await
            .unwrap();
        let (updated, _) = snapshot_reply(&mut client, session, Some(2), None, Some(&token)).await;
        assert_ne!(updated.head_token.unwrap(), text(&token));
        assert_eq!(updated.head_unchanged, None);
        assert_eq!(updated.watermark, full.watermark);
        assert_eq!(updated.before, full.before);
        assert_eq!(
            synthetic_text(updated.messages.items.last().unwrap()),
            "Edited at the same watermark"
        );
        other_server.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
    }))
    .await;
}

#[compio::test]
async fn assistant_preview_refreshes_flattened_rows_without_changing_original_revisions() {
    use ycoding_core::ycoding_store::session::{MessageTable, reserve_sequence};
    use ycoding_protocol::{
        transcript::segment_revision, v5::session_message_assistant_content_item::Kind,
    };

    bounded(Box::pin(async {
        let session = "ses_typed_preview";
        let id = "msg_typed_preview";
        insert_session(session, "/project", None).await;
        let output = "x".repeat(80_000);
        let reply = |answer: &str| {
            let body = format!(
                r#"{{
                "time":{{"created":1,"completed":6}},"agent":"build","model":{{"id":"m1","providerID":"p1"}},
                "content":[{{"type":"reasoning","text":"PRIVATE_FIRST"}},
                 {{"type":"tool","id":"call_1","name":"shell","time":{{"created":2,"ran":3,"completed":4}},
                 "state":{{"status":"completed","input":{{"command":"echo __file__"}},"structured":{{}},
                 "content":[{{"type":"text","text":"{output}MATCH_ONLY_IN_TOOL"}}]}}}},
                 {{"type":"reasoning","text":"PRIVATE_LAST"}},
                 {{"type":"text","phase":"final_answer","text":"{answer}"}}]}}"#
            );
            message(session, id, "assistant", 1, &body)
        };
        let original = reply("Saved **the file**.");
        let expected = original.info().unwrap();
        world()
            .store
            .submit(move |tx| {
                MessageTable::insert(tx, &original)?;
                reserve_sequence(tx, &session.into(), 2)?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let snapshot = |transcript: Option<v5::SnapshotTranscriptKnown>| {
            v5::SessionSnapshotRequest {
                params: v5::SessionSnapshotRequestParams {
                    session_id: text(session),
                },
                query: v5::SessionSnapshotQuery {
                    limit: Some(1),
                    max_row_bytes: Some(65_536),
                    known_head: transcript.is_none().then(|| text("")),
                    outline: transcript.is_none().then_some(true),
                    transcript,
                    ..Default::default()
                },
            }
            .encode_to_vec()
        };
        let read = |query| {
            v5::SessionMessageRequest {
                params: v5::SessionMessageRequestParams {
                    session_id: text(session),
                    message_id: text(id),
                },
                query: Some(query),
            }
            .encode_to_vec()
        };
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let initial: v5::SessionSnapshotResult = success(
            client
                .call("session.snapshot", session_scope(session), snapshot(None))
                .await,
        );
        assert_eq!(initial.data.oversized, [text(id)]);
        let outline = &initial.data.outline[0];
        assert!(outline.shortened);
        let known = |row| {
            Some(v5::SnapshotTranscriptKnown {
                source_epoch: Some(initial.data.source_epoch.clone()),
                rows: vec![row],
                segments: vec![],
            })
        };
        let flattened = v5::SnapshotMessageRevision {
            message_id: text(id),
            revision: segment_revision(format!("{}:65536", outline.revision).as_bytes()),
            encoded_bytes: Some(4300),
        };
        let refresh: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope(session),
                    snapshot(known(flattened.clone())),
                )
                .await,
        );
        let refresh = refresh.data.transcript.unwrap();
        let projected = &refresh.rows[0];
        assert_ne!(
            projected.row.revision, flattened.revision,
            "a cached shell transcript cannot substitute for a typed preview"
        );
        assert_ne!(projected.row.revision, outline.revision);
        let bytes: Vec<u8> = projected
            .references
            .as_ref()
            .unwrap()
            .items
            .iter()
            .flat_map(|revision| {
                refresh
                    .segments
                    .iter()
                    .find(|segment| &segment.revision == revision)
                    .unwrap()
                    .data
                    .iter()
                    .copied()
            })
            .collect();
        assert_eq!(projected.row.encoded_bytes, Some(bytes.len() as u64));
        let row = v5::SessionMessageInfo::decode(bytes.as_slice()).unwrap();
        assert_eq!(
            initial.data.messages.items.as_slice(),
            std::slice::from_ref(&row)
        );
        let Some(v5::session_message_info::Kind::Value8(assistant)) = &row.kind else {
            panic!("expected assistant")
        };
        assert_eq!(assistant.content.items.len(), 2);
        let Some(Kind::Value3(tool)) = &assistant.content.items[0].kind else {
            panic!("expected tool")
        };
        assert_eq!(units(&tool.id), "call_1");
        let Some(Kind::Value1(answer)) = &assistant.content.items[1].kind else {
            panic!("expected answer")
        };
        assert_eq!(units(&answer.text), "Saved **the file**.");
        assert_eq!(answer.phase, Some(2));
        assert!(initial.data.head_token.is_none());
        let fresh = snapshot(known(projected.row.clone()));
        let reused: v5::SessionSnapshotResult = success(
            client
                .call("session.snapshot", session_scope(session), fresh.clone())
                .await,
        );
        assert_eq!(reused.data.oversized, [text(id)]);
        let cached = reused.data.transcript.unwrap();
        assert!(cached.segments.is_empty() && cached.rows[0].references.is_none());
        let found: v5::SessionMessageResult = success(
            client
                .call(
                    "session.message",
                    session_scope(session),
                    read(v5::SessionMessageRequestQuery {
                        max_bytes: Some(65_536),
                        search: Some(text("match_only_in_tool")),
                        ..Default::default()
                    }),
                )
                .await,
        );
        assert_eq!(found.data, row);
        let slice = found.slice.unwrap();
        assert_eq!(slice.revision, outline.revision);
        let prefix = "shell {\"command\":\"echo __file__\"}\n\n";
        let readable = format!("{prefix}{output}MATCH_ONLY_IN_TOOL\n\nSaved **the file**.");
        assert_eq!(slice.found, Some((prefix.len() + output.len()) as u64));
        assert_eq!(slice.total, readable.len() as u64);
        assert_eq!(units(&slice.text), readable[slice.offset as usize..]);
        let start = slice.found.unwrap() - slice.offset;
        let end = slice.found_end.unwrap() - slice.offset;
        assert_eq!(
            &units(&slice.text)[start as usize..end as usize],
            "MATCH_ONLY_IN_TOOL"
        );
        let mut raw = String::new();
        let mut at = Some(0);
        while let Some(offset) = at {
            let piece: v5::SessionMessageResult = success(
                client
                    .call(
                        "session.message",
                        session_scope(session),
                        read(v5::SessionMessageRequestQuery {
                            record: Some(true),
                            offset: Some(offset),
                            limit: Some(32_768),
                            ..Default::default()
                        }),
                    )
                    .await,
            );
            let slice = piece.slice.unwrap();
            assert_eq!(slice.revision, outline.revision);
            assert_eq!(slice.offset, raw.len() as u64);
            raw.push_str(&units(&slice.text));
            at = slice.next;
        }
        assert_eq!(
            session_message::Info::decode(&parse_json(&raw).unwrap()).unwrap(),
            expected
        );
        assert!(raw.contains("PRIVATE_FIRST") && raw.contains("PRIVATE_LAST"));
        let updated = reply("Revised answer.");
        world()
            .store
            .submit(move |tx| MessageTable::put(tx, &updated))
            .unwrap()
            .await
            .unwrap();
        let changed: v5::SessionSnapshotResult = success(
            client
                .call("session.snapshot", session_scope(session), fresh)
                .await,
        );
        assert_eq!(changed.data.watermark, initial.data.watermark);
        let latest = changed.data.transcript.unwrap();
        assert_ne!(latest.rows[0].row.revision, projected.row.revision);
        assert!(latest.rows[0].references.is_some());
        let current: v5::SessionMessageResult = success(
            client
                .call(
                    "session.message",
                    session_scope(session),
                    read(v5::SessionMessageRequestQuery {
                        max_bytes: Some(65_536),
                        ..Default::default()
                    }),
                )
                .await,
        );
        assert_ne!(current.slice.unwrap().revision, outline.revision);
        assert_ne!(current.data, row);
        server.shutdown().await.unwrap();
    }))
    .await;
}

#[compio::test]
async fn segmented_snapshot_reconnect_skips_unchanged_large_tool_output_at_the_same_watermark() {
    use std::collections::HashMap;
    use ycoding_core::ycoding_store::session::{MessageTable, reserve_sequence};
    use ycoding_protocol::transcript::segment_revision;

    bounded(Box::pin(async {
        let session = "ses_segmented_snapshot";
        insert_session(session, "/project", None).await;
        let output = "tool response payload ".repeat(8_192);
        let assistant = |answer| message(session, "msg_segmented_assistant", "assistant", 2,
            &format!(r#"{{"time":{{"created":2,"completed":3}},"agent":"build","model":{{"id":"m1","providerID":"p1"}},"content":[{{"type":"tool","id":"call_1","name":"read","state":{{"status":"completed","input":{{"path":"synthetic"}},"structured":{{}},"content":[{{"type":"text","text":"{output}"}}]}},"time":{{"created":2,"ran":2,"completed":3}}}},{{"type":"text","text":"{answer}"}}]}}"#));
        let first = assistant("first answer");
        let updated = assistant("revised answer");
        first.info().expect("valid completed tool and assistant text");
        let older = message(session, "msg_segmented_older", "synthetic", 1, r#"{"text":"older","time":{"created":1}}"#);
        world().store.submit(move |tx| {
            MessageTable::insert(tx, &older)?;
            MessageTable::insert(tx, &first)?;
            reserve_sequence(tx, &session.into(), 3)?;
            Ok(())
        }).unwrap().await.unwrap();
        let request = |known: v5::SnapshotTranscriptKnown| v5::SessionSnapshotRequest {
            params: v5::SessionSnapshotRequestParams { session_id: text(session) },
            query: v5::SessionSnapshotQuery { limit: Some(2), transcript: Some(known), ..Default::default() },
        }.encode_to_vec();
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut initial = Client::open(server.address(), &[]).await.unwrap();
        let first: v5::SessionSnapshotResult = success(initial.call("session.snapshot", session_scope(session), request(Default::default())).await);
        let before = first.data.transcript.unwrap();
        assert!(first.data.messages.items.is_empty());
        assert_eq!(before.rows.len(), 2);
        assert!(before.segments.iter().any(|part| part.data == output.as_bytes()));
        let mut parts = before.segments.iter().map(|part| {
            assert_eq!(segment_revision(&part.data), part.revision);
            (part.revision.clone(), part.data.clone())
        }).collect::<HashMap<_, _>>();
        drop(initial);
        world().store.submit(move |tx| MessageTable::put(tx, &updated)).unwrap().await.unwrap();
        let full_start = std::time::Instant::now();
        let mut full_client = Client::open(server.address(), &[]).await.unwrap();
        let (full, full_bytes) = snapshot_reply(&mut full_client, session, Some(2), None, None).await;
        let full_micros = full_start.elapsed().as_micros();
        drop(full_client);
        let claimed = v5::SnapshotTranscriptKnown {
            source_epoch: Some(first.data.source_epoch),
            rows: before.rows.iter().map(|entry| entry.row.clone()).collect(),
            segments: parts.keys().cloned().collect(),
        };
        let delta_start = std::time::Instant::now();
        let mut reconnected = Client::open(server.address(), &[]).await.unwrap();
        let outcome = reconnected.call("session.snapshot", session_scope(session), request(claimed)).await;
        let delta_bytes = match &outcome {
            ycoding_protocol::connection::Outcome::Success { payload, .. } => payload.payload.len(),
            ycoding_protocol::connection::Outcome::BulkSuccess { bytes, .. } => bytes.len(),
            other => panic!("expected conditional snapshot success, got {other:?}"),
        };
        let delta: v5::SessionSnapshotResult = success(outcome);
        assert_eq!(delta.data.watermark, full.watermark);
        assert_eq!(delta.data.watermark, first.data.watermark);
        let delta = delta.data.transcript.unwrap();
        assert!(delta.rows[0].references.is_none());
        assert_eq!(delta.rows[0].row, before.rows[0].row);
        assert_ne!(delta.rows[1].row.revision, before.rows[1].row.revision);
        assert!(!delta.segments.is_empty());
        for part in delta.segments {
            assert_eq!(segment_revision(&part.data), part.revision);
            assert!(parts.insert(part.revision, part.data).is_none());
        }
        let merged = delta.rows[1].references.as_ref().unwrap().items.iter()
            .flat_map(|revision| parts[revision].iter().copied()).collect::<Vec<_>>();
        let decoded = v5::SessionMessageInfo::decode(merged.as_slice()).unwrap();
        let delta_micros = delta_start.elapsed().as_micros();
        assert_eq!(decoded, full.messages.items[1]);
        assert!(delta_bytes < full_bytes / 10);
        eprintln!("snapshot protobuf payload bytes: full={full_bytes}, reconnect={delta_bytes}; reconnect-to-decode us: full={full_micros}, segmented={delta_micros}");
        server.shutdown().await.unwrap();
    })).await;
}

#[compio::test]
async fn snapshot_returns_the_newest_hundred_with_cursor_paging_and_one_watermark() {
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let scope = || session_scope("ses_history");

        let first: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    scope(),
                    snapshot_request("ses_history", None, None),
                )
                .await,
        );
        let first = first.data;
        assert_eq!(first.messages.items.len(), 100);
        assert!(synthetic_text(&first.messages.items[0]).starts_with("105-"));
        assert!(synthetic_text(&first.messages.items[99]).starts_with("204-"));
        assert_eq!(units(&first.source_epoch), "source-epoch-test");
        assert_eq!(units(&first.session.id), "ses_history");
        assert_eq!(first.watermark.r#type, 1);
        assert_eq!(units(&first.watermark.aggregate_id), "ses_history");
        assert_eq!(first.watermark.seq, Some(500));
        let cursor = units(first.before.as_ref().expect("an older page exists"));

        let second: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    scope(),
                    snapshot_request("ses_history", Some(100), Some(&cursor)),
                )
                .await,
        );
        let second = second.data;
        assert_eq!(second.messages.items.len(), 100);
        assert!(synthetic_text(&second.messages.items[0]).starts_with("005-"));
        assert!(synthetic_text(&second.messages.items[99]).starts_with("104-"));
        assert_eq!(second.watermark.seq, Some(500));

        let cursor = units(second.before.as_ref().unwrap());
        let last: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    scope(),
                    snapshot_request("ses_history", Some(100), Some(&cursor)),
                )
                .await,
        );
        assert_eq!(last.data.messages.items.len(), 5);
        assert!(synthetic_text(&last.data.messages.items[0]).starts_with("000-"));
        assert!(last.data.before.is_none());

        let descriptor = operation("session.snapshot");
        for (name, query) in [(
            "garbage cursor",
            snapshot_request("ses_history", None, Some("not a cursor")),
        )] {
            let payload = rejected(client.call("session.snapshot", scope(), query).await);
            assert_eq!(
                payload.type_name,
                v5::InvalidCursorError::full_name(),
                "{name}"
            );
            assert!(descriptor.error_types.contains(&payload.type_name));
        }
        let foreign_cursor = units(
            &success::<v5::SessionSnapshotResult>(
                client
                    .call(
                        "session.snapshot",
                        session_scope("ses_rich"),
                        snapshot_request("ses_rich", Some(2), None),
                    )
                    .await,
            )
            .data
            .before
            .unwrap(),
        );
        let payload = rejected(
            client
                .call(
                    "session.snapshot",
                    scope(),
                    snapshot_request("ses_history", None, Some(&foreign_cursor)),
                )
                .await,
        );
        assert_eq!(payload.type_name, v5::InvalidCursorError::full_name());

        let missing = rejected(
            client
                .call(
                    "session.snapshot",
                    session_scope("ses_nowhere"),
                    snapshot_request("ses_nowhere", None, None),
                )
                .await,
        );
        assert_eq!(missing.type_name, v5::SessionNotFoundError::full_name());
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn snapshot_cursor_without_an_explicit_limit_is_rejected() {
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let first: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope("ses_history"),
                    snapshot_request("ses_history", None, None),
                )
                .await,
        );
        let cursor = units(first.data.before.as_ref().expect("an older page exists"));
        let descriptor = operation("session.snapshot");
        let payload = rejected(
            client
                .call(
                    "session.snapshot",
                    session_scope("ses_history"),
                    snapshot_request("ses_history", None, Some(&cursor)),
                )
                .await,
        );
        assert_eq!(payload.type_name, v5::InvalidCursorError::full_name());
        assert!(descriptor.error_types.contains(&payload.type_name));
        let error = v5::InvalidCursorError::decode(payload.payload.as_slice()).unwrap();
        assert!(units(&error.message).contains("window limit"));
        server.shutdown().await.unwrap();
    })
    .await;
}

#[path = "../../core/tests/session_support/checkpoint.rs"]
mod checkpoint;

#[compio::test]
async fn messages_and_snapshot_pages_keep_the_originals_a_compaction_covers() {
    bounded(async {
        let world = world();
        let scenario =
            checkpoint::scenario(&world.store, &world.core.sessions, "ses_checkpoint", 50).await;
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let scope = || session_scope("ses_checkpoint");
        let id = |info: &v5::SessionMessageInfo| {
            use v5::session_message_info::Kind;
            match info.kind.as_ref().unwrap() {
                Kind::Value1(message) => units(&message.id),
                Kind::Value2(message) => units(&message.id),
                Kind::Value3(message) => units(&message.id),
                Kind::Value4(message) => units(&message.id),
                Kind::Value5(message) => units(&message.id),
                Kind::Value6(message) => units(&message.id),
                Kind::Value7(message) => units(&message.id),
                Kind::Value8(message) => units(&message.id),
                Kind::Value9(message) => format!("{message:?}"),
            }
        };
        let listed: v5::SessionMessagesResult = success(
            client
                .call(
                    "session.messages",
                    scope(),
                    messages_request("ses_checkpoint"),
                )
                .await,
        );
        let listed = listed.data.data.items;
        let shown = listed.iter().map(id).collect::<Vec<_>>();
        let originals = [
            &scenario.ids.first_user,
            &scenario.ids.first_answer,
            &scenario.ids.fork_target,
            &scenario.ids.failed_answer,
            &scenario.ids.covered_user,
            &scenario.ids.boundary,
            &scenario.ids.tail_user,
            &scenario.ids.tail_answer,
            &scenario.ids.failed_tail,
        ];
        assert_eq!(
            shown
                .iter()
                .filter(|id| originals.contains(id))
                .collect::<Vec<_>>(),
            originals
        );
        assert!(!shown.iter().any(|id| id.starts_with("msg_compaction_")));

        let mut paged = Vec::new();
        let mut before: Option<String> = None;
        loop {
            let page: v5::SessionSnapshotResult = success(
                client
                    .call(
                        "session.snapshot",
                        scope(),
                        snapshot_request("ses_checkpoint", Some(3), before.as_deref()),
                    )
                    .await,
            );
            let mut items = page.data.messages.items;
            assert!(!items.is_empty());
            assert!(items.len() <= 3);
            items.extend(paged);
            paged = items;
            match page.data.before {
                Some(cursor) => before = Some(units(&cursor)),
                None => break,
            }
        }
        assert_eq!(paged.iter().map(id).collect::<Vec<_>>(), shown);

        let context = world
            .core
            .sessions
            .context(&checkpoint::id("ses_checkpoint"))
            .unwrap();
        assert!(
            context[0]
                .id()
                .as_lossless()
                .to_utf8()
                .unwrap()
                .starts_with("msg_compaction_")
        );
        for covered in &originals[..6] {
            assert!(
                !context
                    .iter()
                    .any(|message| message.id().as_lossless().as_str() == Some(covered.as_str()))
            );
        }
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn snapshot_windows_fit_the_field_bound_and_oversized_reads_fail_alone() {
    bounded(async {
        let session = "ses_field_bound";
        insert_session(session, "/project", None).await;
        let values = (0..4000).map(|value| value.to_string()).collect::<Vec<_>>().join(",");
        let rows = (0..12)
            .map(|index| {
                message(
                    session,
                    &format!("msg_field_{index:02}"),
                    "agent-switched",
                    index + 1,
                    &format!(
                        r#"{{"time":{{"created":{index}}},"agent":"build","metadata":{{"values":[{values}]}}}}"#
                    ),
                )
            })
            .collect::<Vec<_>>();
        world()
            .store
            .submit(move |tx| {
                for row in &rows {
                    ycoding_core::ycoding_store::session::MessageTable::insert(tx, row)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let encoded = |page: &v5::SessionSnapshotResult| page.encode_to_vec();

        let id = client
            .send(
                "session.snapshot",
                session_scope(session),
                snapshot_query(session, None, None, Some("")),
            )
            .await;
        let newest: v5::SessionSnapshotResult = success(client.settle(&id).await);
        assert!(
            ycoding_protocol::validate_binary(
                &v5::SessionSnapshotResult::full_name(),
                &encoded(&newest)
            )
            .is_ok()
        );
        let window = newest.data.messages.items.len();
        assert!((1..12).contains(&window), "window {window}");
        assert!(newest.data.head_token.is_none());
        let mut ids = newest
            .data
            .messages
            .items
            .iter()
            .map(message_id)
            .collect::<Vec<_>>();
        let mut before = newest.data.before.as_ref().map(units);
        while let Some(cursor) = before {
            let page: v5::SessionSnapshotResult = success(
                client
                    .call(
                        "session.snapshot",
                        session_scope(session),
                        snapshot_request(session, Some(100), Some(&cursor)),
                    )
                    .await,
            );
            assert!(!page.data.messages.items.is_empty());
            let mut older = page.data.messages.items.iter().map(message_id).collect::<Vec<_>>();
            older.append(&mut ids);
            ids = older;
            before = page.data.before.as_ref().map(units);
        }
        assert_eq!(
            ids,
            (0..12)
                .map(|index| format!("msg_field_{index:02}"))
                .collect::<Vec<_>>()
        );

        let payload = rejected(
            client
                .call(
                    "session.messages",
                    session_scope(session),
                    messages_request(session),
                )
                .await,
        );
        assert!(
            operation("session.messages")
                .error_types
                .contains(&payload.type_name)
        );
        assert_eq!(payload.type_name, v5::UnknownError::full_name());
        let error = v5::UnknownError::decode(payload.payload.as_slice()).unwrap();
        assert!(units(&error.message).contains("typed message bound"));

        let after: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope(session),
                    snapshot_request(session, Some(1), None),
                )
                .await,
        );
        assert_eq!(after.data.messages.items.len(), 1);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn snapshot_single_oversized_message_preserves_older_page() {
    bounded(async {
        let session = "ses_snapshot_large_message";
        insert_session(session, "/project", None).await;
        let values = (0..40_000)
            .map(|value| value.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let rows = [
            message(
                session,
                "msg_snapshot_older",
                "agent-switched",
                1,
                r#"{"time":{"created":1},"agent":"build"}"#,
            ),
            message(
                session,
                "msg_snapshot_large",
                "agent-switched",
                2,
                &format!(
                    r#"{{"time":{{"created":2}},"agent":"build","metadata":{{"values":[{values}]}}}}"#
                ),
            ),
            message(
                session,
                "msg_snapshot_tool",
                "assistant",
                3,
                &format!(
                    r#"{{"time":{{"created":3}},"agent":"build","model":{{"id":"m1","providerID":"p1"}},"content":[{{"type":"tool","id":"call_1","name":"read","state":{{"status":"completed","input":{{}},"content":[],"structured":{{}},"result":[{values}]}},"time":{{"created":3}}}}]}}"#
                ),
            ),
            message(
                session,
                "msg_snapshot_newest",
                "agent-switched",
                4,
                r#"{"time":{"created":4},"agent":"build"}"#,
            ),
        ];
        world()
            .store
            .submit(move |tx| {
                for row in &rows {
                    ycoding_core::ycoding_store::session::MessageTable::insert(tx, row)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        for _ in 0..2 {
            let mut before = None;
            let mut watermark = None;
            for index in (0..4).rev() {
                let page: v5::SessionSnapshotResult = success(
                    client
                        .call(
                            "session.snapshot",
                            session_scope(session),
                            snapshot_request(session, Some(5), before.as_deref()),
                        )
                        .await,
                );
                assert_eq!(page.data.messages.items.len(), 1);
                if let Some(expected) = &watermark {
                    assert_eq!(&page.data.watermark, expected);
                } else {
                    watermark = Some(page.data.watermark.clone());
                }
                let message = &page.data.messages.items[0];
                match index {
                    3 => {
                        assert_eq!(message_id(message), "msg_snapshot_newest");
                        let Some(v5::session_message_info::Kind::Value1(agent)) = &message.kind else {
                            panic!("expected agent selection");
                        };
                        assert_eq!(units(&agent.agent), "build");
                    }
                    2 | 1 => {
                        use v5::session_message_info::Kind;
                        match &message.kind {
                            Some(Kind::Value8(assistant)) if index == 2 => {
                                assert_eq!(units(&assistant.id), "msg_snapshot_tool");
                                assert_eq!(assistant.time.created, 3.0);
                                assert!(page.data.oversized.is_empty());
                            }
                            Some(Kind::Value1(agent)) if index == 1 => {
                                assert_eq!(units(&agent.id), "msg_snapshot_large");
                                assert_eq!(units(&agent.agent), "build");
                                assert_eq!(agent.time.created, 2.0);
                                assert!(page.data.oversized.is_empty());
                            }
                            other => panic!("the shortened row changed its kind: {other:?}"),
                        }
                    }
                    _ => assert_eq!(message_id(message), "msg_snapshot_older"),
                }
                before = page.data.before.as_ref().map(units);
                assert_eq!(before.is_some(), index > 0);
            }
        }
        let id = session_message::Id::new("msg_snapshot_large").unwrap();
        let (_, stored) = world().core.sessions.message(&id).unwrap().unwrap();
        let session_message::Info::AgentSelected(stored) = stored else {
            panic!("expected persisted agent selection");
        };
        let Some(ycoding_core::ycoding_schema::JsonValue::Array(values)) =
            stored.metadata.as_ref().unwrap().get(&"values".into()) else {
                panic!("expected original metadata");
            };
        assert_eq!(values.len(), 40_000);
        let values = (0..40_000).map(|value| value.to_string()).collect::<Vec<_>>().join(",");
        insert_message(
            session,
            "msg_snapshot_oversized_head",
            "agent-switched",
            5,
            &format!(r#"{{"time":{{"created":5}},"agent":"build","metadata":{{"values":[{values}]}}}}"#),
        ).await;
        let (preview, _) = snapshot_reply(&mut client, session, Some(1), None, Some("")).await;
        assert_eq!(preview.messages.items.len(), 1);
        let Some(v5::session_message_info::Kind::Value1(short)) = &preview.messages.items[0].kind else {
            panic!("the shortened head changed its kind");
        };
        assert_eq!(units(&short.id), "msg_snapshot_oversized_head");
        assert_eq!(units(&short.agent), "build");
        assert!(preview.before.is_some());
        assert!(preview.head_token.is_none());
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn a_snapshot_with_byte_limits_shortens_large_rows_that_stay_readable_in_parts() {
    bounded(async {
        let session = "ses_byte_limits";
        insert_session(session, "/project", None).await;
        let body = "ก🌍x".repeat(40_000);
        insert_message(
            session,
            "msg_byte_small",
            "user",
            1,
            r#"{"time":{"created":1},"text":"small"}"#,
        )
        .await;
        insert_message(
            session,
            "msg_byte_large",
            "user",
            2,
            &format!(r#"{{"time":{{"created":2}},"text":"{body}"}}"#),
        )
        .await;
        insert_message(
            session,
            "msg_byte_last",
            "user",
            3,
            r#"{"time":{"created":3},"text":"last"}"#,
        )
        .await;
        let numbers = vec!["1"; 60_000].join(",");
        insert_message(
            session,
            "msg_byte_wide",
            "assistant",
            4,
            &format!(r#"{{"time":{{"created":4}},"agent":"build","model":{{"id":"m1","providerID":"p1"}},"content":[{{"type":"tool","id":"call_1","name":"write","time":{{"created":4}},"state":{{"status":"running","input":{{"list":[{numbers}]}},"content":[],"structured":{{}}}}}}]}}"#),
        )
        .await;
        insert_message(
            session,
            "msg_byte_metadata",
            "user",
            5,
            &format!(r#"{{"time":{{"created":5}},"text":"noted","metadata":{{"note":"{}"}}}}"#, "m".repeat(400_000)),
        )
        .await;
        insert_message(
            session,
            "msg_byte_tiny",
            "user",
            6,
            r#"{"time":{"created":6},"text":"."}"#,
        )
        .await;
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let page = |max_row_bytes| {
            v5::SessionSnapshotRequest {
                params: v5::SessionSnapshotRequestParams {
                    session_id: text(session),
                },
                query: v5::SessionSnapshotQuery {
                    limit: Some(100),
                    max_bytes: Some(4 << 20),
                    max_row_bytes,
                    ..Default::default()
                },
            }
            .encode_to_vec()
        };
        let whole: v5::SessionSnapshotResult = success(
            client
                .call("session.snapshot", session_scope(session), page(None))
                .await,
        );
        assert!(whole.data.oversized.is_empty());
        let short: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope(session),
                    page(Some(65_536)),
                )
                .await,
        );
        assert_eq!(short.data.messages.items.len(), 6);
        assert_eq!(
            short.data.oversized.iter().map(units).collect::<Vec<_>>(),
            ["msg_byte_large", "msg_byte_wide", "msg_byte_metadata"]
        );
        for (index, expected) in [(0, "small"), (2, "last"), (4, "noted"), (5, ".")] {
            let Some(v5::session_message_info::Kind::Value3(user)) =
                &short.data.messages.items[index].kind
            else {
                panic!("expected a user message at {index}");
            };
            assert_eq!(units(&user.text), expected);
        }
        assert!(short.encoded_len() < 65_536);

        let read = |max_bytes, offset, limit| {
            v5::SessionMessageRequest {
                params: v5::SessionMessageRequestParams {
                    session_id: text(session),
                    message_id: text("msg_byte_large"),
                },
                query: Some(v5::SessionMessageRequestQuery {
                    max_bytes,
                    offset,
                    limit,
                    ..Default::default()
                }),
            }
            .encode_to_vec()
        };
        let first: v5::SessionMessageResult = success(
            client
                .call(
                    "session.message",
                    session_scope(session),
                    read(Some(65_536), None, None),
                )
                .await,
        );
        assert_eq!(first.slice.as_ref().unwrap().offset, 0);
        let mut joined = String::new();
        let mut at = Some(0);
        while let Some(offset) = at {
            let part: v5::SessionMessageResult = success(
                client
                    .call(
                        "session.message",
                        session_scope(session),
                        read(None, Some(offset), Some(50_001)),
                    )
                    .await,
            );
            assert!(part.encoded_len() < 65_536);
            let part = part.slice.unwrap();
            assert_eq!((part.offset, part.total), (offset, body.len() as u64));
            joined.push_str(&units(&part.text));
            at = part.next;
        }
        assert!(joined == body);
        let whole: v5::SessionMessageResult = success(
            client
                .call(
                    "session.message",
                    session_scope(session),
                    message_request(session, "msg_byte_large"),
                )
                .await,
        );
        assert!(whole.slice.is_none());

        let outlined = |bodies| {
            v5::SessionSnapshotRequest {
                params: v5::SessionSnapshotRequestParams {
                    session_id: text(session),
                },
                query: v5::SessionSnapshotQuery {
                    limit: Some(200),
                    oldest: Some(true),
                    max_bytes: Some(4 << 20),
                    max_row_bytes: Some(65_536),
                    outline: Some(true),
                    bodies,
                    ..Default::default()
                },
            }
            .encode_to_vec()
        };
        let light: v5::SessionSnapshotResult = success(
            client
                .call("session.snapshot", session_scope(session), outlined(Some(false)))
                .await,
        );
        let full: v5::SessionSnapshotResult = success(
            client
                .call("session.snapshot", session_scope(session), outlined(None))
                .await,
        );
        assert!(light.data.messages.items.is_empty());
        assert!(light.encoded_len() < 4_096);
        assert_eq!(full.data.messages.items.len(), 6);
        let named = |page: &v5::SessionSnapshotResult| {
            page.data
                .outline
                .iter()
                .map(|row| (units(&row.message_id), row.revision.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(named(&light), named(&full));
        let cut = |row: &&v5::SnapshotOutlineRow| row.shortened;
        assert_eq!(
            full.data.outline.iter().filter(cut).map(|row| units(&row.message_id)).collect::<Vec<_>>(),
            ["msg_byte_large", "msg_byte_wide", "msg_byte_metadata"]
        );
        for (id, revision) in named(&full) {
            let mut json = String::new();
            let mut at = Some(0);
            while let Some(offset) = at {
                let part: v5::SessionMessageResult = success(
                    client
                        .call(
                            "session.message",
                            session_scope(session),
                            v5::SessionMessageRequest {
                                params: v5::SessionMessageRequestParams {
                                    session_id: text(session),
                                    message_id: text(&id),
                                },
                                query: Some(v5::SessionMessageRequestQuery {
                                    record: Some(true),
                                    offset: Some(offset),
                                    limit: Some(100_000),
                                    ..Default::default()
                                }),
                            }
                            .encode_to_vec(),
                        )
                        .await,
                );
                let slice = part.slice.unwrap();
                assert_eq!(slice.revision, revision);
                json.push_str(&units(&slice.text));
                at = slice.next;
            }
            let id = session_message::Id::new(id).unwrap();
            let (_, stored) = world().core.sessions.message(&id).unwrap().unwrap();
            let read = session_message::Info::decode(
                &ycoding_core::ycoding_schema::parse_json(&json).unwrap(),
            )
            .unwrap();
            assert!(read == stored);
        }
        server.shutdown().await.unwrap();
    })
    .await;
}

fn message_id(info: &v5::SessionMessageInfo) -> String {
    let Some(v5::session_message_info::Kind::Value1(agent)) = &info.kind else {
        panic!("expected an agent-switched message");
    };
    units(&agent.id)
}

fn messages_request(session: &str) -> Vec<u8> {
    v5::SessionMessagesRequest {
        params: v5::SessionMessagesRequestParams {
            session_id: text(session),
        },
    }
    .encode_to_vec()
}

fn message_request(session: &str, message: &str) -> Vec<u8> {
    v5::SessionMessageRequest {
        params: v5::SessionMessageRequestParams {
            session_id: text(session),
            message_id: text(message),
        },
        query: None,
    }
    .encode_to_vec()
}

#[compio::test]
async fn every_message_family_converts_with_its_exact_fields() {
    use v5::session_message_info::Kind;
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let all: v5::SessionMessagesResult = success(
            client
                .call(
                    "session.messages",
                    session_scope("ses_rich"),
                    messages_request("ses_rich"),
                )
                .await,
        );
        let items = all.data.data.items;
        assert_eq!(items.len(), 11);
        let kinds = items
            .iter()
            .map(|item| match item.kind.as_ref().unwrap() {
                Kind::Value1(_) => "agent",
                Kind::Value2(_) => "model",
                Kind::Value3(_) => "user",
                Kind::Value4(_) => "synthetic",
                Kind::Value5(_) => "system",
                Kind::Value6(_) => "skill",
                Kind::Value7(_) => "shell",
                Kind::Value8(_) => "assistant",
                Kind::Value9(_) => "compaction",
            })
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                "agent",
                "model",
                "user",
                "synthetic",
                "system",
                "skill",
                "shell",
                "assistant",
                "compaction",
                "compaction",
                "compaction"
            ]
        );

        let Some(Kind::Value1(agent)) = &items[0].kind else {
            unreachable!()
        };
        assert_eq!(units(&agent.agent), "build");
        assert_eq!(agent.metadata.as_ref().unwrap().entries.len(), 1);
        let Some(Kind::Value2(model)) = &items[1].kind else {
            unreachable!()
        };
        assert_eq!(units(model.model.variant.as_ref().unwrap()), "high");
        assert_eq!(units(&model.previous.as_ref().unwrap().id), "m0");

        let Some(Kind::Value3(user)) = &items[2].kind else {
            unreachable!()
        };
        assert_eq!((user.time.created, user.time.consumed), (3.0, Some(4.0)));
        let reviewer = &user.agents.as_ref().unwrap().items[0];
        assert_eq!(units(&reviewer.name), "reviewer");
        assert_eq!(units(&reviewer.mention.as_ref().unwrap().text), "@rev");
        let metadata = &user.metadata.as_ref().unwrap().entries[0];
        let Some(v5::value::Kind::List(list)) = &metadata.value.kind else {
            panic!("list")
        };
        assert!(
            matches!(list.items[0].kind, Some(v5::value::Kind::Number(number)) if number == 1.0)
        );
        assert!(matches!(
            list.items[1].kind,
            Some(v5::value::Kind::Boolean(true))
        ));
        assert!(matches!(list.items[2].kind, Some(v5::value::Kind::Null(_))));

        let Some(Kind::Value7(shell)) = &items[6].kind else {
            unreachable!()
        };
        assert_eq!(shell.status, 4, "memory-limit");
        assert_eq!(shell.exit, Some(0.0));
        assert_eq!(shell.output.as_ref().unwrap().size, 2);

        let Some(Kind::Value8(assistant)) = &items[7].kind else {
            unreachable!()
        };
        assert_eq!(assistant.finish, Some(3));
        assert_eq!(assistant.cost, Some(0.5));
        assert_eq!(assistant.tokens.as_ref().unwrap().cache.write, 5.0);
        let diagnostics = assistant.diagnostics.as_ref().unwrap();
        assert_eq!(diagnostics.context_limit, Some(1000));
        assert_eq!(
            diagnostics.context_breakdown.as_ref().unwrap().tool_calls,
            6
        );
        let cache = diagnostics.provider_cache.as_ref().unwrap();
        assert_eq!(
            (cache.mechanism, cache.read_reported, cache.write_reported),
            (7, false, true)
        );
        assert_eq!(units(&assistant.error.as_ref().unwrap().message), "y");
        let retry = assistant.retry.as_ref().unwrap();
        assert_eq!((retry.attempt, retry.at), (1, 12.0));
        let content = &assistant.content.items;
        assert_eq!(content.len(), 4);
        let Some(v5::session_message_assistant_content_item::Kind::Value1(text_part)) =
            &content[0].kind
        else {
            panic!("text")
        };
        assert_eq!(text_part.phase, Some(2));
        let Some(v5::session_message_assistant_content_item::Kind::Value2(reasoning)) =
            &content[1].kind
        else {
            panic!("reasoning")
        };
        assert_eq!(reasoning.state.as_ref().unwrap().entries.len(), 1);
        let Some(v5::session_message_assistant_content_item::Kind::Value3(tool)) = &content[2].kind
        else {
            panic!("tool")
        };
        assert_eq!(tool.executed, Some(true));
        assert_eq!(
            (tool.time.created, tool.time.ran, tool.time.completed),
            (10.0, Some(10.0), Some(11.0))
        );
        let Some(v5::session_message_assistant_tool_state::Kind::Value3(completed)) =
            &tool.state.kind
        else {
            panic!("completed")
        };
        assert_eq!(completed.content.items.len(), 2);
        assert!(matches!(
            completed.result.as_ref().unwrap().kind,
            Some(v5::value::Kind::Object(_))
        ));
        let Some(v5::session_message_assistant_content_item::Kind::Value3(streaming)) =
            &content[3].kind
        else {
            panic!("tool")
        };
        assert!(matches!(
            streaming.state.kind,
            Some(v5::session_message_assistant_tool_state::Kind::Value1(_))
        ));

        let Some(Kind::Value9(compaction)) = &items[9].kind else {
            unreachable!()
        };
        let Some(v5::session_message_compaction::Kind::Value2(running)) = &compaction.kind else {
            panic!("running")
        };
        let Some(v5::session_message_compaction_value2::Kind::Value2(running)) = &running.kind
        else {
            panic!("current running")
        };
        assert_eq!(running.pressure.as_ref().unwrap().safe_input_tokens, 20);
        assert_eq!(running.trigger, 4);
        let Some(Kind::Value9(compaction)) = &items[10].kind else {
            unreachable!()
        };
        let Some(v5::session_message_compaction::Kind::Value4(failed)) = &compaction.kind else {
            panic!("failed")
        };
        let Some(v5::session_message_compaction_value4::Kind::Value2(failed)) = &failed.kind else {
            panic!("current failed")
        };
        assert_eq!((failed.code, failed.trigger), (7, 3));

        let one: v5::SessionMessageResult = success(
            client
                .call(
                    "session.message",
                    session_scope("ses_rich"),
                    message_request("ses_rich", "msg_rich_08"),
                )
                .await,
        );
        assert_eq!(one.data, items[7]);

        let descriptor = operation("session.message");
        for foreign in [("ses_rich", "msg_h_000"), ("ses_rich", "msg_absent")] {
            let payload = rejected(
                client
                    .call(
                        "session.message",
                        session_scope(foreign.0),
                        message_request(foreign.0, foreign.1),
                    )
                    .await,
            );
            assert_eq!(
                payload.type_name,
                v5::MessageNotFoundError::full_name(),
                "{foreign:?}"
            );
            assert!(descriptor.error_types.contains(&payload.type_name));
        }
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn the_full_transcript_streams_as_typed_bulk() {
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let id = client
            .send(
                "session.messages",
                session_scope("ses_history"),
                messages_request("ses_history"),
            )
            .await;
        let outcome = client.settle(&id).await;
        let ycoding_protocol::connection::Outcome::BulkSuccess { start, bytes, .. } = &outcome
        else {
            panic!("a 205-message transcript exceeds the inline bound: {outcome:?}");
        };
        assert_eq!(start.byte_count as usize, bytes.len());
        assert!(start.chunk_count >= 3);
        let all = v5::SessionMessagesResult::decode(bytes.as_slice()).unwrap();
        assert_eq!(all.data.data.items.len(), 205);
        assert!(synthetic_text(&all.data.data.items[0]).starts_with("000-"));
        assert!(synthetic_text(&all.data.data.items[204]).starts_with("204-"));
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn pending_list_returns_user_and_synthetic_inputs_in_admission_order() {
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let prompt = |id: &str, delivery: i32, body: &str| {
            v5::SessionPromptRequest {
                params: v5::SessionPromptRequestParams {
                    session_id: text("ses_pending"),
                },
                payload: v5::SessionPromptRequestPayload {
                    text_upload: None,
                    id: Some(text(id)),
                    text: text(body),
                    files: None,
                    agents: Some(v5::SessionPromptRequestPayloadAgents {
                        items: vec![v5::PromptAgentAttachment {
                            name: text("reviewer"),
                            mention: Some(v5::PromptMention {
                                start: 0.0,
                                end: 1.0,
                                text: text("@r"),
                            }),
                        }],
                    }),
                    metadata: None,
                    delivery: Some(delivery),
                    resume: Some(false),
},
            }
            .encode_to_vec()
        };
        for (id, delivery, body) in [
            ("msg_pend_1", v5::SessionPromptRequestPayloadDelivery::Steer as i32, "first"),
            ("msg_pend_2", v5::SessionPromptRequestPayloadDelivery::Queue as i32, "second"),
        ] {
            let _: v5::SessionPromptResult = success(
                client
                    .call("session.prompt", session_scope("ses_pending"), prompt(id, delivery, body))
                    .await,
            );
        }
        world()
            .core
            .sessions
            .admit(ycoding_core::session::pending::Request {
                id: session_message::Id::new("msg_pend_3").unwrap(),
                session_id: ycoding_core::ycoding_schema::session::Id::new("ses_pending").unwrap(),
                input: session_pending::Message::decode(
                    &parse_json(
                        r#"{"type":"synthetic","data":{"text":"sys note","description":"why","metadata":{"a":1}},"delivery":"queue"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
                event_id: ycoding_core::ycoding_schema::event::Id::new("evt_pend_3").unwrap(),
                created: 30,
            })
            .await
            .unwrap();

        let list: v5::SessionPendingListResult = success(
            client
                .call(
                    "session.pending.list",
                    session_scope("ses_pending"),
                    v5::SessionPendingListRequest {
                        include_edit_revision: None,
                        params: v5::SessionPendingListRequestParams {
                            session_id: text("ses_pending"),
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        use v5::session_pending_info::Kind;
        let items = list.data.items;
        assert_eq!(items.len(), 3);
        let Some(Kind::Value1(first)) = &items[0].kind else { panic!("user") };
        assert_eq!((units(&first.id).as_str(), first.delivery, units(&first.data.text).as_str()), ("msg_pend_1", 1, "first"));
        assert_eq!(first.data.agents.as_ref().unwrap().items.len(), 1);
        assert!(first.admitted_seq < match &items[1].kind { Some(Kind::Value1(second)) => second.admitted_seq, _ => panic!("user") });
        let Some(Kind::Value1(second)) = &items[1].kind else { unreachable!() };
        assert_eq!(second.delivery, 2);
        let Some(Kind::Value2(synthetic)) = &items[2].kind else { panic!("synthetic") };
        assert_eq!(units(synthetic.data.description.as_ref().unwrap()), "why");
        assert_eq!(synthetic.data.metadata.as_ref().unwrap().entries.len(), 1);
        assert_eq!(synthetic.delivery, 2);
        assert_eq!(synthetic.time_created, 30.0);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn a_snapshot_taken_while_a_reply_is_written_carries_all_of_it_so_far() {
    bounded(Box::pin(async {
        let session = "ses_live_reply";
        insert_session(session, "/project", None).await;
        let row = message(
            session,
            "msg_live_reply",
            "assistant",
            1,
            r#"{"agent":"build","model":{"id":"m","providerID":"p"},"content":[{"type":"text","text":""}],"time":{"created":1}}"#,
        );
        world()
            .store
            .submit(move |tx| {
                ycoding_core::ycoding_store::session::MessageTable::insert(tx, &row)?;
                ycoding_core::ycoding_store::session::reserve_sequence(tx, &session.into(), 3)?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let (before, _) = snapshot_reply(&mut client, session, Some(2), None, Some("")).await;
        let token = units(before.head_token.as_ref().unwrap());
        for delta in ["one ", "two "] {
            world()
                .core
                .events
                .emit(
                    ycoding_core::event_feed::Data::SessionTextDelta(Box::new(
                        ycoding_core::event_feed::ephemeral::Fragment {
                            session_id: ycoding_core::ycoding_schema::session::Id::new(session)
                                .unwrap(),
                            assistant_message_id: session_message::Id::new("msg_live_reply")
                                .unwrap(),
                            ordinal: ycoding_core::ycoding_schema::schema::NonNegativeInt::new(0)
                                .unwrap(),
                            delta: delta.into(),
                        },
                    )),
                    None,
                )
                .unwrap();
        }
        let (during, _) =
            snapshot_reply(&mut client, session, Some(2), None, Some(token.as_str())).await;
        assert_eq!(during.head_unchanged, None);
        assert!(format!("{:?}", before.messages.items[0]).find("ycoding.live").is_none());
        let shown = format!("{:?}", during.messages.items[0]);
        assert!(shown.contains("ycoding.live"), "{shown}");
        let Some(v5::session_message_info::Kind::Value8(assistant)) =
            &during.messages.items[0].kind
        else {
            panic!("expected an assistant message: {shown}");
        };
        assert!(assistant.metadata.is_some());
    }))
    .await;
}
