use ycoding_core::session::{history::Source, history_pruning, store::Service};
use ycoding_schema::{
    DomainEncode, JsonValue, parse_json, session, session_message, session_skill_status::State,
};
use ycoding_store::{
    KeyPart, Store,
    session::{EventTable, Message, MessageTable, NewEvent},
    tuple_key,
};

#[path = "session_support/mod.rs"]
mod support;

fn id() -> session::Id {
    session::Id::new("ses_one").unwrap()
}

fn row(id: &str, type_: &str, seq: i64, data: &str) -> Message {
    Message {
        id: id.into(),
        session_id: "ses_one".into(),
        type_: type_.into(),
        seq,
        time_created: seq,
        time_updated: seq,
        data: parse_json(data).unwrap(),
    }
}

fn insert(store: &Store, rows: Vec<Message>) {
    store
        .submit(move |tx| {
            for row in &rows {
                MessageTable::insert(tx, row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn message_id(message: &session_message::Info) -> String {
    let JsonValue::Object(fields) = message.encode() else {
        panic!()
    };
    let Some(JsonValue::String(id)) = fields.get(&"id".into()) else {
        panic!()
    };
    id.as_str().unwrap().into()
}

fn ids<T: std::borrow::Borrow<session_message::Info>>(messages: &[T]) -> Vec<String> {
    messages
        .iter()
        .map(|message| message_id(message.borrow()))
        .collect()
}

#[test]
fn snapshot_lookahead_does_not_materialize_the_older_tool_result() {
    use ycoding_core::session::history::{cursor, window};
    use ycoding_store::{TableSpec, resources::KvTable};

    let store = support::store();
    let text = (0..3000u64)
        .map(|number| format!("{:016x}", number.wrapping_mul(0x9e3779b97f4a7c15)))
        .collect::<String>();
    let tool = format!(
        r#"{{"type":"tool","id":"call_lookahead","name":"read","time":{{"created":1}},"state":{{"status":"completed","input":{{}},"structured":{{}},"content":[{{"type":"text","text":"{text}"}}],"result":"{text}"}}}}"#
    );
    insert(
        &store,
        vec![
            row("msg_older_tool", "assistant", 1, &assistant(&[tool])),
            row(
                "msg_newest",
                "synthetic",
                2,
                r#"{"text":"Newest","time":{"created":2}}"#,
            ),
        ],
    );

    let id = id();
    let mut read = store.read_statement(100);
    let newest = window(&read.client().snapshot().unwrap(), &id, 1, None).unwrap();
    assert_eq!(ids(&newest.messages), ["msg_newest"]);
    assert_eq!(read.usage().tables.get(KvTable::NAME), None);

    read.reset();
    let before = cursor(&id, newest.before.as_deref().unwrap()).unwrap();
    let older = window(&read.client().snapshot().unwrap(), &id, 1, Some(before)).unwrap();
    assert_eq!(ids(&older.messages), ["msg_older_tool"]);
    assert_eq!(read.usage().tables.get(KvTable::NAME), Some(&1));
    assert!(older.before.is_none());
}

#[compio::test]
async fn full_size_active_snapshot_is_conditional_without_a_head_cache() {
    use ycoding_core::{generation_activity, session::history::SnapshotHeadRequest};
    use ycoding_schema::LosslessString;

    let store = support::store();
    insert(
        &store,
        (1..=151)
            .map(|seq| {
                row(
                    &format!("msg_full_{seq}"),
                    "synthetic",
                    seq,
                    r#"{"text":"A transcript row","time":{"created":1}}"#,
                )
            })
            .collect(),
    );
    let service = Service::new(store.client());
    let activity = generation_activity::Service::new(0, 0);
    let known = LosslessString::default();
    let (page, head) = service
        .snapshot_conditional_async(
            &id(),
            150,
            None,
            &activity,
            Some(SnapshotHeadRequest {
                known: &known,
                source_epoch: "full-page",
                bounds: (u64::MAX, u64::MAX),
            }),
        )
        .await
        .unwrap();
    assert_eq!(page.messages.len(), 150);
    assert_eq!(message_id(&page.messages[0]), "msg_full_2");
    assert_eq!(page.before, page.cursors.first().cloned());
    let known = LosslessString::from(
        head.expect("every active page limit has a conditional head")
            .token,
    );
    let (unchanged, head) = service
        .snapshot_conditional_async(
            &id(),
            150,
            None,
            &activity,
            Some(SnapshotHeadRequest {
                known: &known,
                source_epoch: "full-page",
                bounds: (u64::MAX, u64::MAX),
            }),
        )
        .await
        .unwrap();
    assert!(head.unwrap().unchanged);
    assert!(unchanged.messages.is_empty());
    let (refreshed, head) = service
        .snapshot_conditional_async(
            &id(),
            150,
            None,
            &activity,
            Some(SnapshotHeadRequest {
                known: &known,
                source_epoch: "full-page",
                bounds: (u64::MAX, 65_536),
            }),
        )
        .await
        .unwrap();
    assert!(!head.unwrap().unchanged);
    assert_eq!(refreshed.messages.len(), 150);
}

const PAGE_BYTES: usize = 8 * 1024 * 1024;

fn large(seq: i64, bytes: usize, text: &str) -> Message {
    large_as("synthetic", seq, bytes, text)
}

/// The message bodies read since `read` was made. The service keeps the first client it is given, so
/// a reset would count nothing.
fn bodies(read: &ycoding_store::ReadStatement) -> usize {
    use ycoding_store::{TableSpec, session::TranscriptBodyTable};
    read.usage()
        .tables
        .get(TranscriptBodyTable::NAME)
        .copied()
        .unwrap_or_default()
}

fn large_as(kind: &str, seq: i64, bytes: usize, text: &str) -> Message {
    let filling = (0..bytes / 16)
        .map(|part| {
            format!(
                "{:016x}",
                (part as u64 + seq as u64).wrapping_mul(0x9e3779b97f4a7c15)
            )
        })
        .collect::<String>();
    row(
        &format!("msg_large_{seq:02}"),
        kind,
        seq,
        &format!(r#"{{"text":"{text}{filling}","time":{{"created":{seq}}}}}"#),
    )
}

#[compio::test]
async fn pages_of_huge_messages_stay_within_the_byte_limit_and_still_reach_every_message() {
    use ycoding_core::{generation_activity, session::history::Position};

    let huge = 7;
    let store = support::store();
    for seq in 1..=12 {
        let bytes = if seq == huge {
            12 * 1024 * 1024
        } else {
            3 * 1024 * 1024
        };
        insert(&store, vec![large(seq, bytes, "")]);
    }
    let read = store.read_statement(1_000_000);
    let service = Service::new(read.client().clone());
    let activity = generation_activity::Service::new(0, 0);
    let expected: Vec<_> = (1..=12).map(|seq| format!("msg_large_{seq:02}")).collect();

    for newest_first in [true, false] {
        let mut position = if newest_first {
            Position::Newest
        } else {
            Position::Oldest
        };
        let mut seen = Vec::new();
        loop {
            let before = bodies(&read);
            let page = service
                .snapshot_conditional_async(&id(), 100, position.clone(), &activity, None)
                .await
                .unwrap()
                .0;
            let decoded = bodies(&read) - before;
            assert!((1..=2).contains(&decoded), "{position:?}: {decoded}");
            let text: usize = page
                .messages
                .iter()
                .map(|message| match message.as_ref() {
                    session_message::Info::Synthetic(message) => message.text.len(),
                    _ => panic!("a synthetic message"),
                })
                .sum();
            let page_ids = ids(&page.messages);
            assert!(!page_ids.is_empty());
            assert!(text <= PAGE_BYTES || page_ids == ["msg_large_07"]);
            let edge = if newest_first {
                seen.splice(0..0, page_ids.iter().cloned());
                page.before.is_some().then(|| page_ids[0].clone())
            } else {
                seen.extend(page_ids.iter().cloned());
                page.after
                    .is_some()
                    .then(|| page_ids.last().unwrap().clone())
            };
            let Some(edge) = edge else { break };
            position = if newest_first {
                Position::Before(edge)
            } else {
                Position::After(edge)
            };
        }
        assert_eq!(seen, expected);
    }

    for seq in 1..=12 {
        let target = session_message::Id::new(format!("msg_large_{seq:02}")).unwrap();
        let page = service
            .snapshot_conditional_async(&id(), 100, Position::Around(target), &activity, None)
            .await
            .unwrap()
            .0;
        let found = ids(&page.messages);
        assert!(found.contains(&format!("msg_large_{seq:02}")));
        assert_eq!(page.before.is_some(), found[0] != "msg_large_01");
        assert_eq!(
            page.after.is_some(),
            found.last().unwrap() != "msg_large_12"
        );
    }
    let foreign = service
        .snapshot_conditional_async(
            &id(),
            100,
            Position::Before("msg_of_another_session".into()),
            &activity,
            None,
        )
        .await;
    assert!(matches!(
        foreign,
        Err(ycoding_store::Error::Domain {
            kind: "invalid_cursor",
            ..
        })
    ));
}

#[compio::test]
async fn a_search_reads_one_bounded_slice_at_a_time_and_goes_on_to_the_match() {
    use ycoding_core::session::history::Position;

    let store = support::store();
    insert(&store, vec![large_as("user", 1, 1024, "Needle ")]);
    insert(
        &store,
        vec![row(
            "msg_hidden",
            "synthetic",
            3_010,
            r#"{"text":"<system-update>Needle","time":{"created":1},"metadata":{"contextSource":"session-state"}}"#,
        )],
    );
    for seq in 2..=9 {
        insert(&store, vec![large(seq, 3 * 1024 * 1024, "")]);
    }
    insert(
        &store,
        (10..=3_009)
            .map(|seq| {
                row(
                    &format!("msg_small_{seq}"),
                    "synthetic",
                    seq,
                    r#"{"text":"Small","time":{"created":1}}"#,
                )
            })
            .collect(),
    );
    let read = store.read_statement(1_000_000);
    let service = Service::new(read.client().clone());
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    let mut position = Position::Newest;
    let mut slices = 0;
    let (page, found) = loop {
        let before = bodies(&read);
        let (page, found) = service
            .search_snapshot_async(&id(), 100, "needle", position, &activity)
            .await
            .unwrap();
        let decoded = bodies(&read) - before;
        slices += 1;
        assert!(slices <= 8);
        if found.is_some() {
            break (page, found);
        }
        assert!((1..=2_048).contains(&decoded), "{decoded}");
        assert!(page.messages.is_empty() && page.revisions.is_empty());
        position = Position::Before(page.before.unwrap());
    };
    let hit = session_message::Id::new("msg_large_01").unwrap();
    assert_eq!(found, Some(hit));
    assert_eq!(ids(&page.messages)[0], "msg_large_01");
    assert!(slices >= 4, "{slices}");
    let before = bodies(&read);
    let (page, found) = service
        .search_snapshot_async(
            &id(),
            100,
            "absent",
            Position::Before("msg_large_02".into()),
            &activity,
        )
        .await
        .unwrap();
    assert!(found.is_none() && page.messages.is_empty());
    assert_eq!((page.before, page.after), (None, None));
    assert_eq!(
        bodies(&read) - before,
        1,
        "only the searched message is read"
    );
}

#[compio::test]
async fn a_page_with_a_match_still_holds_the_match_while_the_message_is_edited() {
    use ycoding_core::session::{history::Position, readable::Needle};

    let store = support::store();
    let text = |hit: bool| {
        row(
            "msg_edited",
            "user",
            2,
            if hit {
                r#"{"text":"A needle","time":{"created":1}}"#
            } else {
                r#"{"text":"Nothing","time":{"created":1}}"#
            },
        )
    };
    let other = |seq| {
        row(
            &format!("msg_other_{seq}"),
            "user",
            seq,
            r#"{"text":"Other","time":{"created":1}}"#,
        )
    };
    insert(&store, vec![other(1), text(true), other(3)]);
    let service = Service::new(store.client());
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    let needle = Needle::new("needle").unwrap();
    let done = std::cell::Cell::new(false);
    let edits = async {
        for round in 0..400 {
            let next = text(round % 2 == 1);
            store
                .submit(move |tx| MessageTable::put(tx, &next))
                .unwrap()
                .await
                .unwrap();
        }
        done.set(true);
    };
    let reads = async {
        let (mut hits, mut misses) = (0, 0);
        while !done.get() || hits == 0 {
            let (page, found) = service
                .search_snapshot_async(&id(), 10, "needle", Position::Newest, &activity)
                .await
                .unwrap();
            match found {
                Some(found) => {
                    let message = page
                        .messages
                        .iter()
                        .find(|message| message.id() == &found)
                        .unwrap();
                    assert!(needle.find(message, 0).is_some());
                    hits += 1;
                }
                None => {
                    assert!(page.messages.is_empty());
                    misses += 1;
                }
            }
        }
        (hits, misses)
    };
    let ((), (hits, _)) = futures_util::join!(edits, reads);
    assert!(hits > 0);
}

#[compio::test]
async fn a_page_of_wide_values_stays_within_the_decoded_limit_and_reaches_every_message() {
    use ycoding_core::{generation_activity, session::history::Position};

    let store = support::store();
    let zeros = |count: usize| vec!["0"; count].join(",");
    for seq in 1..=8 {
        let count = if seq == 4 { 3_000_000 } else { 400_000 };
        insert(
            &store,
            vec![row(
                &format!("msg_wide_{seq}"),
                "synthetic",
                seq,
                &format!(
                    r#"{{"text":"Wide","time":{{"created":1}},"metadata":{{"zeros":[{}]}}}}"#,
                    zeros(count)
                ),
            )],
        );
    }
    let service = Service::new(store.client());
    let activity = generation_activity::Service::new(0, 0);
    let expected: Vec<_> = (1..=8).map(|seq| format!("msg_wide_{seq}")).collect();
    for newest_first in [true, false] {
        let mut position = if newest_first {
            Position::Newest
        } else {
            Position::Oldest
        };
        let mut seen = Vec::new();
        loop {
            let page = service
                .snapshot_conditional_async(&id(), 100, position, &activity, None)
                .await
                .unwrap()
                .0;
            let held: usize = page
                .messages
                .iter()
                .map(|message| match message.as_ref() {
                    session_message::Info::Synthetic(message) => {
                        message.metadata.as_ref().unwrap().heap_bytes()
                    }
                    _ => panic!("a synthetic message"),
                })
                .sum();
            assert!(held <= 32 * 1024 * 1024 || page.messages.len() == 1);
            assert_eq!(page.messages.len(), page.revisions.len());
            let found = ids(&page.messages);
            let edge = if newest_first {
                seen.splice(0..0, found.iter().cloned());
                page.before.map(|_| Position::Before(found[0].clone()))
            } else {
                seen.extend(found.iter().cloned());
                page.after
                    .map(|_| Position::After(found.last().unwrap().clone()))
            };
            let Some(next) = edge else { break };
            position = next;
        }
        assert_eq!(seen, expected);
    }
    for seq in 1..=8 {
        let id_ = session_message::Id::new(format!("msg_wide_{seq}")).unwrap();
        let page = service
            .snapshot_conditional_async(&id(), 100, Position::Around(id_), &activity, None)
            .await
            .unwrap()
            .0;
        let found = ids(&page.messages);
        assert!(found.contains(&format!("msg_wide_{seq}")));
        assert_eq!(page.before.is_some(), found[0] != "msg_wide_1");
        assert_eq!(page.after.is_some(), found.last().unwrap() != "msg_wide_8");
    }
}

#[compio::test]
async fn warm_window_skips_descriptors_and_bodies_but_reads_current_commit() {
    use ycoding_core::generation_activity;
    use ycoding_store::{
        TableSpec,
        session::{TranscriptBodyTable, TranscriptRowTable},
    };

    let store = support::store();
    insert(
        &store,
        (1..=151)
            .map(|seq| {
                row(
                    &format!("msg_warm_{seq}"),
                    "synthetic",
                    seq,
                    r#"{"text":"Original","time":{"created":1}}"#,
                )
            })
            .collect(),
    );
    let (committed, observed) = async_channel::bounded(1);
    let (release, resume) = std::sync::mpsc::channel();
    let resume = std::sync::Mutex::new(resume);
    let _observation = store.observe_projections(move |tables, _, _, _| {
        if tables.contains(&TranscriptRowTable::NAME) {
            committed.try_send(()).unwrap();
            resume
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(20))
                .unwrap();
            return false;
        }
        true
    });
    let read = store.read_statement(10_000);
    let service = Service::new(read.client().clone());
    let activity = generation_activity::Service::new(0, 0);
    let first = service
        .snapshot_staged_async(&id(), 150, None, &activity)
        .await
        .unwrap();
    let baseline = read.usage();
    assert_eq!(
        service
            .snapshot_staged_async(&id(), 150, None, &activity)
            .await
            .unwrap(),
        first
    );
    assert_eq!(
        read.usage().tables.get(TranscriptRowTable::NAME),
        baseline.tables.get(TranscriptRowTable::NAME)
    );
    assert_eq!(
        read.usage().tables.get(TranscriptBodyTable::NAME),
        baseline.tables.get(TranscriptBodyTable::NAME)
    );

    let mut other = row(
        "msg_other_warm_1",
        "synthetic",
        1,
        r#"{"text":"Unrelated","time":{"created":1}}"#,
    );
    other.session_id = "ses_two".into();
    let (entered, running) = async_channel::bounded(1);
    let (proceed, barrier) = std::sync::mpsc::channel();
    let blocker = store
        .submit(move |_| {
            entered.try_send(()).unwrap();
            barrier
                .recv_timeout(std::time::Duration::from_secs(20))
                .unwrap();
            Ok(())
        })
        .unwrap();
    running.recv().await.unwrap();
    let earlier = store
        .submit(move |tx| MessageTable::insert(tx, &other))
        .unwrap();
    let latest = store
        .submit(|tx| {
            MessageTable::put(
                tx,
                &row(
                    "msg_warm_151",
                    "synthetic",
                    151,
                    r#"{"text":"Changed","time":{"created":1}}"#,
                ),
            )
        })
        .unwrap();
    proceed.send(()).unwrap();
    blocker.await.unwrap();
    observed.recv().await.unwrap();
    let pending = service
        .snapshot_staged_async(&id(), 150, None, &activity)
        .await;
    release.send(()).unwrap();
    earlier.await.unwrap();
    latest.await.unwrap();
    let pending = pending.unwrap();
    assert_eq!(pending.watermark, first.watermark);
    assert_ne!(pending.revisions.last(), first.revisions.last());
    assert!(
        matches!(pending.messages.last().map(AsRef::as_ref), Some(session_message::Info::Synthetic(row)) if row.text.as_str() == Some("Changed"))
    );
    assert_eq!(
        read.usage().tables.get(TranscriptBodyTable::NAME),
        Some(&151)
    );
    assert_eq!(
        service
            .snapshot_staged_async(&id(), 150, None, &activity)
            .await
            .unwrap(),
        pending
    );
}

#[compio::test]
async fn prepared_pages_reopen_without_reading_canonical_bodies() {
    use ycoding_core::{generation_activity, session::history::SnapshotHeadRequest};
    use ycoding_schema::LosslessString;
    use ycoding_store::{
        Metadata, Options, TableSpec, native, project,
        resources::KvTable,
        session::{SessionTable, TranscriptBodyTable},
    };

    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = Directory(std::env::temp_dir().join(format!(
        "ycoding-prepared-transcript-{}",
        std::process::id()
    )));
    std::fs::create_dir(&directory.0).unwrap();
    let path = directory.0.join("transcript.redb");
    let catalog = native::catalog(native::DatabaseKind::Core);
    let store =
        Store::initialize(&path, Options::core(), catalog, Metadata::new([91; 16], 1)).unwrap();
    store
        .submit(|tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_one".into(),
                    worktree: "/project".into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            SessionTable::insert(tx, &support::record("ses_one"))
        })
        .unwrap()
        .await
        .unwrap();
    insert(
        &store,
        (1..=170)
            .map(|seq| {
                row(
                    &format!("msg_prepared_{seq}"),
                    "synthetic",
                    seq,
                    r#"{"text":"Prepared","time":{"created":1}}"#,
                )
            })
            .collect(),
    );
    let tool_result = (0..200u64)
        .map(|value| format!("{value:04x}"))
        .collect::<String>();
    let tool_json = format!(
        r#"{{"type":"tool","id":"call_reopen","name":"read","time":{{"created":1}},"state":{{"status":"completed","input":{{}},"structured":{{}},"content":[{{"type":"text","text":"{tool_result}"}}],"result":"{tool_result}"}}}}"#
    );
    insert(
        &store,
        vec![row(
            "msg_prepared_tool",
            "assistant",
            171,
            &assistant(&[tool_json]),
        )],
    );
    store.shutdown().unwrap();

    let store = Store::open(&path, Options::core(), catalog).unwrap();
    let statement = store.client().read_statement(4_000);
    let service = Service::new(statement.client().clone());
    let activity = generation_activity::Service::new(0, 0);
    let (page, head) = service
        .snapshot_conditional_async(
            &id(),
            150,
            None,
            &activity,
            Some(SnapshotHeadRequest {
                known: &LosslessString::from(""),
                source_epoch: "reopen",
                bounds: (u64::MAX, u64::MAX),
            }),
        )
        .await
        .unwrap();
    assert_eq!(page.messages.len(), 150);
    assert_eq!(page.revisions.len(), 150);
    assert!(
        ycoding_schema::stringify_json(&page.messages.last().unwrap().encode())
            .contains(&tool_result)
    );
    let known = LosslessString::from(head.unwrap().token);
    let (unchanged, head) = service
        .snapshot_conditional_async(
            &id(),
            150,
            None,
            &activity,
            Some(SnapshotHeadRequest {
                known: &known,
                source_epoch: "reopen",
                bounds: (u64::MAX, u64::MAX),
            }),
        )
        .await
        .unwrap();
    assert!(head.unwrap().unchanged);
    assert!(unchanged.messages.is_empty());
    assert_eq!(
        statement.usage().tables.get(TranscriptBodyTable::NAME),
        Some(&150)
    );
    assert_eq!(statement.usage().tables.get(MessageTable::NAME), None);
    assert_eq!(statement.usage().tables.get(EventTable::NAME), None);

    store
        .submit(|tx| {
            MessageTable::put(
                tx,
                &row(
                    "msg_prepared_169",
                    "synthetic",
                    169,
                    r#"{"text":"Changed","time":{"created":1}}"#,
                ),
            )
        })
        .unwrap()
        .await
        .unwrap();
    let changed = service
        .snapshot_staged_async(&id(), 150, None, &activity)
        .await
        .unwrap();
    assert_eq!(
        statement.usage().tables.get(TranscriptBodyTable::NAME),
        Some(&151)
    );
    assert_eq!(statement.usage().tables.get(MessageTable::NAME), None);
    assert_eq!(
        page.revisions
            .iter()
            .zip(&changed.revisions)
            .filter(|(old, new)| old != new)
            .count(),
        1
    );
    let older = service
        .snapshot_staged_async(&id(), 150, changed.before.as_deref(), &activity)
        .await
        .unwrap();
    assert_eq!(older.messages.len(), 21);
    assert!(older.before.is_none());
    assert_eq!(
        statement.usage().tables.get(TranscriptBodyTable::NAME),
        Some(&172)
    );
    assert_eq!(statement.usage().tables.get(MessageTable::NAME), None);
    assert_eq!(statement.usage().tables.get(KvTable::NAME), None);
    drop(service);
    store.shutdown().unwrap();
}

#[compio::test]
async fn staged_snapshot_updates_the_newest_window_and_backfills_a_deleted_row() {
    use ycoding_core::generation_activity;
    use ycoding_store::session::{SessionTable, reserve_sequence};

    let store = support::store();
    let service = Service::new(store.client());
    let activity = generation_activity::Service::new(0, 0);
    let session = id();
    let message = |seq: i64, text: &str| {
        row(
            &format!("msg_staged_{seq}"),
            "synthetic",
            seq,
            &format!(r#"{{"text":"{text}","time":{{"created":{seq}}}}}"#),
        )
    };
    insert(
        &store,
        (1..=101)
            .map(|seq| message(seq, &format!("Message {seq}")))
            .collect(),
    );
    let initial = service
        .snapshot_staged_async(&session, 100, None, &activity)
        .await
        .unwrap();
    assert_eq!(message_id(&initial.messages[0]), "msg_staged_2");
    assert_eq!(initial.messages.len(), 100);
    assert_eq!(initial.before.as_ref(), initial.cursors.first());

    let changed = message(101, "Changed in place");
    store
        .submit(move |tx| {
            let owner = ycoding_schema::LosslessString::from("ses_one");
            let mut session = tx
                .get::<SessionTable>(&tuple_key(&[KeyPart::String(&owner)]))?
                .unwrap();
            session.title = "Renamed".into();
            SessionTable::put(tx, &session)?;
            reserve_sequence(tx, &owner, 102)?;
            MessageTable::put(tx, &changed)
        })
        .unwrap()
        .await
        .unwrap();
    let edited = service
        .snapshot_staged_async(&session, 100, None, &activity)
        .await
        .unwrap();
    assert_eq!(edited.messages[..99], initial.messages[..99]);
    assert!(
        matches!(&*edited.messages[99], session_message::Info::Synthetic(message)
        if message.text.as_str() == Some("Changed in place"))
    );
    assert_eq!(edited.before, initial.before);
    assert_eq!(edited.cursors, initial.cursors);
    assert_eq!(edited.session.title.as_str(), Some("Renamed"));
    assert_eq!(edited.watermark, Some(102));

    store
        .submit(|tx| {
            tx.delete::<MessageTable>(&tuple_key(&[KeyPart::String(&"msg_staged_101".into())]))
        })
        .unwrap()
        .await
        .unwrap();
    let backfilled = service
        .snapshot_staged_async(&session, 100, None, &activity)
        .await
        .unwrap();
    assert_eq!(message_id(&backfilled.messages[0]), "msg_staged_1");
    assert_eq!(backfilled.messages[1..], initial.messages[..99]);
    assert!(backfilled.before.is_none());
    let newest = service
        .snapshot_staged_async(&session, 1, None, &activity)
        .await
        .unwrap();
    assert_eq!(newest.messages, backfilled.messages[99..]);
    let older = service
        .snapshot_staged_async(&session, 100, newest.before.as_deref(), &activity)
        .await
        .unwrap();
    assert_eq!(older.messages, backfilled.messages[..99]);
    assert!(older.before.is_none());
}

#[test]
fn snapshot_notices_bound_local_and_inherited_payloads_before_decoding() {
    use ycoding_schema::{JsonObject, instruction};
    use ycoding_store::session::{
        Document, Event, InstructionState, InstructionStateTable, SessionTable,
    };
    for forked in [false, true] {
        let store = support::store();
        let target = if forked { "ses_notice_fork" } else { "ses_one" };
        store
            .submit(move |tx| {
                if forked {
                    let mut fork = support::record(target);
                    fork.fork_session_id = Some("ses_one".into());
                    fork.fork_seq = Some(10);
                    SessionTable::insert(tx, &fork)?;
                }
                for owner in ["ses_one", target] {
                    ycoding_store::session::reserve_sequence(tx, &owner.into(), 12)?;
                }
                for seq in [4, 8, 10] {
                    let mut message = row(
                        &format!("msg_notice_{seq}"),
                        "synthetic",
                        seq,
                        &format!(r#"{{"text":"Message {seq}","time":{{"created":{seq}}}}}"#),
                    );
                    message.session_id = target.into();
                    MessageTable::insert(tx, &message)?;
                }
                for seq in [1, 2, 12] {
                    EventTable::insert(
                        tx,
                        &Event {
                            id: format!("evt_notice_{seq}").into(),
                            aggregate_id: "ses_one".into(),
                            seq,
                            created: seq,
                            type_: "session.instructions.updated.2".into(),
                            data: JsonValue::String(
                                "invalid instruction payload outside the window".into(),
                            ),
                        },
                    )?;
                }
                for (owner, seq, name) in [("ses_one", 9, "core/date"), (target, 11, "core/files")]
                {
                    EventTable::insert(
                        tx,
                        &Event {
                            id: format!("evt_notice_{seq}").into(),
                            aggregate_id: owner.into(),
                            seq,
                            created: seq,
                            type_: "session.instructions.updated.2".into(),
                            data: parse_json(&format!(
                                r#"{{"sessionID":"{owner}","delta":{{"{name}":"{}"}}}}"#,
                                "a".repeat(64)
                            ))
                            .unwrap(),
                        },
                    )?;
                }
                let values = Document::from_domain(&instruction::Values(JsonObject::new()))?;
                InstructionStateTable::insert(
                    tx,
                    &InstructionState {
                        session_id: target.into(),
                        epoch_start: 1,
                        through_seq: if forked { 11 } else { 12 },
                        initial_values: values.clone(),
                        current_values: values,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        let target = session::Id::new(target).unwrap();
        let snapshot = store.snapshot().unwrap();
        let page = ycoding_core::session::history::window(&snapshot, &target, 2, Some(12)).unwrap();
        let labels = page
            .messages
            .iter()
            .map(|message| match message {
                session_message::Info::System(system) => system.text.as_str().unwrap().to_owned(),
                _ => message_id(message),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            ["msg_notice_10", "Instructions updated: core/files"]
        );
        assert_eq!(
            ycoding_core::session::history::cursor(&target, page.before.as_ref().unwrap()).unwrap(),
            10
        );
        let damaged =
            ycoding_core::session::history::window(&snapshot, &target, 1, Some(8)).unwrap();
        assert_eq!(ids(&damaged.messages), ["msg_notice_4"]);
        drop(snapshot);
        store
            .submit(|tx| {
                for seq in [2, 12] {
                    let key = tuple_key(&[KeyPart::String(&format!("evt_notice_{seq}").into())]);
                    let mut event = tx.get::<EventTable>(&key)?.unwrap();
                    event.data = parse_json(&format!(
                        r#"{{"sessionID":"ses_one","delta":{{"core/notice-{seq}":"{}"}}}}"#,
                        "b".repeat(64)
                    ))
                    .unwrap();
                    EventTable::put(tx, &event)?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let snapshot = store.snapshot().unwrap();
        let mut before = None;
        let mut paged = Vec::new();
        loop {
            let page =
                ycoding_core::session::history::window(&snapshot, &target, 1, before).unwrap();
            assert_eq!(page.messages.len(), 1);
            paged.extend(page.messages);
            let Some(cursor) = page.before else { break };
            let next = ycoding_core::session::history::cursor(&target, &cursor).unwrap();
            assert!(before.is_none_or(|previous| next < previous));
            before = Some(next);
        }
        paged.reverse();
        let expected = if forked {
            vec![2, 4, 8, 9, 10, 11]
        } else {
            vec![2, 4, 8, 9, 10, 11, 12]
        };
        assert_eq!(
            ids(&paged),
            expected
                .into_iter()
                .map(|seq| format!("msg_notice_{seq}"))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn snapshot_notices_rebuild_missing_or_stale_instruction_state() {
    use ycoding_schema::{JsonObject, instruction};
    use ycoding_store::session::{Document, Event, InstructionState, InstructionStateTable};
    for cached in [false, true] {
        let store = support::store();
        store
            .submit(move |tx| {
                ycoding_store::session::reserve_sequence(tx, &"ses_one".into(), 3)?;
                for seq in [1, 2] {
                    let hash = if seq == 1 { "a" } else { "b" }.repeat(64);
                    EventTable::insert(
                        tx,
                        &Event {
                            id: format!("evt_cache_{seq}").into(),
                            aggregate_id: "ses_one".into(),
                            seq,
                            created: seq,
                            type_: "session.instructions.updated.2".into(),
                            data: parse_json(&format!(
                                r#"{{"sessionID":"ses_one","delta":{{"core/cache":"{hash}"}}}}"#
                            ))
                            .unwrap(),
                        },
                    )?;
                }
                if cached {
                    let values = Document::from_domain(&instruction::Values(JsonObject::new()))?;
                    InstructionStateTable::insert(
                        tx,
                        &InstructionState {
                            session_id: "ses_one".into(),
                            epoch_start: 1,
                            through_seq: 1,
                            initial_values: values.clone(),
                            current_values: values,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let snapshot = store.snapshot().unwrap();
        let page = ycoding_core::session::history::window(&snapshot, &id(), 1, None).unwrap();
        assert!(page.before.is_none());
        assert_eq!(page.messages.len(), 1);
        assert!(
            matches!(&page.messages[0], session_message::Info::System(system) if system.text.as_str() == Some("Instructions updated: core/cache"))
        );
    }
}

#[test]
fn snapshot_notices_skip_out_of_window_payloads_within_a_small_read_budget() {
    use ycoding_core::session::history::window;
    use ycoding_schema::{JsonObject, instruction};
    use ycoding_store::session::{
        Document, Event, InstructionState, InstructionStateTable, reserve_sequence,
    };

    for (cached, in_window) in [(false, false), (true, false), (true, true)] {
        let store = support::store();
        store
            .submit(move |tx| {
                reserve_sequence(tx, &"ses_one".into(), 201)?;
                EventTable::insert(
                    tx,
                    &Event {
                        id: "evt_old_bad_update".into(),
                        aggregate_id: "ses_one".into(),
                        seq: 2,
                        created: 1,
                        type_: "session.instructions.updated.2".into(),
                        data: JsonValue::Null,
                    },
                )?;
                for seq in 3..=150 {
                    MessageTable::insert(
                        tx,
                        &row(
                            &format!("msg_outside_window_{seq}"),
                            "synthetic",
                            seq,
                            "null",
                        ),
                    )?;
                }
                for (seq, primary) in [
                    (197, "msg_window_earlier"),
                    (198, "msg_window_first"),
                    (201, "msg_window_last"),
                ] {
                    MessageTable::insert(
                        tx,
                        &row(
                            primary,
                            "synthetic",
                            seq,
                            r#"{"text":"In range","time":{"created":1}}"#,
                        ),
                    )?;
                }
                if cached {
                    let values = Document::from_domain(&instruction::Values(JsonObject::new()))?;
                    InstructionStateTable::insert(
                        tx,
                        &InstructionState {
                            session_id: "ses_one".into(),
                            epoch_start: 1,
                            through_seq: if in_window { 200 } else { 1 },
                            initial_values: values.clone(),
                            current_values: values,
                        },
                    )?;
                }
                if in_window {
                    EventTable::insert(
                        tx,
                        &Event {
                            id: "evt_window_empty".into(),
                            aggregate_id: "ses_one".into(),
                            seq: 199,
                            created: 199,
                            type_: "session.instructions.updated.2".into(),
                            data: parse_json(r#"{"sessionID":"ses_one","delta":{}}"#).unwrap(),
                        },
                    )?;
                    EventTable::insert(
                        tx,
                        &Event {
                            id: "evt_window_notice".into(),
                            aggregate_id: "ses_one".into(),
                            seq: 200,
                            created: 200,
                            type_: "session.instructions.updated.2".into(),
                            data: parse_json(&format!(
                                r#"{{"sessionID":"ses_one","delta":{{"core/window":"{}"}}}}"#,
                                "a".repeat(64)
                            ))
                            .unwrap(),
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();

        let read = store.read_statement(48);
        let limit = if in_window { 3 } else { 2 };
        let page = window(&read.client().snapshot().unwrap(), &id(), limit, None).unwrap();
        assert_eq!(page.messages.len(), limit);
        assert_eq!(message_id(&page.messages[0]), "msg_window_first");
        assert_eq!(message_id(page.messages.last().unwrap()), "msg_window_last");
        if in_window {
            assert!(
                matches!(&page.messages[1], session_message::Info::System(system)
                if system.text.as_str() == Some("Instructions updated: core/window"))
            );
        } else {
            assert!(!read.usage().tables.contains_key("event"));
        }
        assert!(page.before.is_some());
        assert!(
            !read
                .usage()
                .tables
                .contains_key("session_message_session_type_seq_idx")
        );
        let snapshot = store.snapshot().unwrap();
        assert_eq!(
            window(&snapshot, &id(), 2, Some(3)).unwrap().messages,
            vec![]
        );
    }
}

fn event(kind: &str, id: &str, now: i64, fields: &str) -> NewEvent {
    NewEvent {
        id: id.into(),
        aggregate_id: "ses_one".into(),
        created: now,
        type_: format!("{kind}.1").into(),
        data: parse_json(&format!(r#"{{"sessionID":"ses_one"{fields}}}"#)).unwrap(),
    }
}

async fn observe(service: &Service, id: &str, now: i64, source: &str, text: &str) {
    service
        .publish(event(
            "session.context.observed",
            id,
            now,
            &format!(r#","source":"{source}","text":"{text}""#),
        ))
        .await
        .unwrap();
}

fn tool(id: &str, status: &str) -> String {
    let state = match status {
        "streaming" => r#"{"status":"streaming","input":"{"}"#.to_string(),
        other => format!(r#"{{"status":"{other}","input":{{}},"structured":{{}},"content":[]}}"#),
    };
    format!(r#"{{"type":"tool","id":"{id}","name":"echo","state":{state},"time":{{"created":1}}}}"#)
}

fn assistant(content: &[String]) -> String {
    format!(
        r#"{{"agent":"build","model":{{"providerID":"test","id":"model"}},"content":[{}],"time":{{"created":1}}}}"#,
        content.join(",")
    )
}

#[test]
fn latest_and_recent_read_every_row_and_unsettled_tools_only_those_after_the_v1_floor() {
    let store = support::store();
    let service = Service::new(store.client());
    let rows = [
        ("assistant", assistant(&[tool("call_before_floor", "running")])),
        (
            "skill",
            r#"{"skill":"review","name":"Review","text":"before floor","time":{"created":1}}"#.into(),
        ),
        ("user", r#"{"text":"before floor","time":{"created":1}}"#.into()),
        (
            "compaction",
            r#"{"reason":"auto","status":"completed","summary":"V1 summary","recent":"","time":{"created":1}}"#.into(),
        ),
        ("user", r#"{"text":"after floor","time":{"created":1}}"#.into()),
        ("assistant", r#"{"bogus":true}"#.into()),
        (
            "assistant",
            assistant(&[
                r#"{"type":"text","text":"Done"}"#.into(),
                tool("call_streaming", "streaming"),
            ]),
        ),
        ("synthetic", r#"{"bogus":true}"#.into()),
        ("assistant", assistant(&[tool("call_completed", "completed")])),
        ("assistant", assistant(&[tool("call_running", "running")])),
        (
            "compaction",
            r#"{"jobID":"cmp_current","trigger":"manual","status":"completed","revision":1,"boundary":{"messageID":"msg_bounded_4","seq":4},"metrics":{"excludedMessages":1,"excludedParts":0,"inputTokens":10,"retainedTokens":5},"time":{"created":1}}"#.into(),
        ),
        ("synthetic", r#"{"text":"newest","time":{"created":1}}"#.into()),
    ];
    insert(
        &store,
        rows.iter()
            .enumerate()
            .map(|(index, (type_, data))| {
                row(&format!("msg_bounded_{index}"), type_, index as i64, data)
            })
            .collect(),
    );
    let named = |indexes: &[usize]| {
        indexes
            .iter()
            .map(|index| format!("msg_bounded_{index}"))
            .collect::<Vec<_>>()
    };

    let latest = |type_: &str| {
        service
            .latest(&id(), type_)
            .unwrap()
            .map(|message| message_id(&message))
    };
    assert_eq!(latest("assistant"), Some("msg_bounded_9".into()));
    assert_eq!(latest("user"), Some("msg_bounded_4".into()));
    assert_eq!(latest("skill"), Some("msg_bounded_1".into()));
    assert_eq!(
        ids(&service.recent(&id(), 4).unwrap()),
        named(&[8, 9, 10, 11])
    );
    assert_eq!(
        ids(&service.unsettled_tool_messages(&id()).unwrap()),
        named(&[6, 9])
    );
    assert_eq!(
        ids(&service.context(&id()).unwrap()),
        named(&[3, 4, 6, 8, 9, 10, 11])
    );

    store
        .submit(|tx| {
            for id in ["msg_bounded_5", "msg_bounded_7"] {
                tx.delete::<MessageTable>(&tuple_key(&[KeyPart::String(&id.into())]))?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let recent = ids(&service.recent(&id(), 100).unwrap());
    assert_eq!(recent, named(&[0, 1, 2, 3, 4, 6, 8, 9, 10, 11]));
    assert_eq!(
        ids(&service.context(&id()).unwrap()),
        named(&[3, 4, 6, 8, 9, 10, 11])
    );
}

#[compio::test]
async fn observation_state_skips_unrelated_corrupt_payloads_and_ignores_untrusted_observations() {
    let store = support::store();
    let service = Service::new(store.client());
    insert(
        &store,
        vec![
            row("msg_corrupt", "assistant", 0, "null"),
            row(
                "msg_untrusted",
                "system",
                1,
                r#"{"text":"Current state","metadata":{"contextSource":"session-state"},"time":{"created":1}}"#,
            ),
        ],
    );
    let observed = service.observation_state(&id()).unwrap();
    assert_eq!(observed.present, vec![Source::SessionState]);
    assert!(observed.latest.is_empty());
    assert!(!format!("{:?}", service.model_history(&id()).unwrap()).contains("msg_corrupt"));
}

#[compio::test]
async fn observation_state_selects_the_newest_trusted_text_per_source_in_chronological_discovery() {
    let store = support::store();
    let service = Service::new(store.client());
    observe(&service, "evt_step", 1, "step-limit", "Limit").await;
    observe(&service, "evt_old", 2, "session-state", "Old state").await;
    observe(&service, "evt_team", 3, "team-view", "Team").await;
    observe(&service, "evt_new", 4, "session-state", "New state").await;
    service
        .publish(event(
            "session.synthetic",
            "evt_forged",
            5,
            r#","text":"Forged state","metadata":{"contextSource":"session-state"}"#,
        ))
        .await
        .unwrap();
    let observed = service.observation_state(&id()).unwrap();
    let texts = observed
        .latest
        .iter()
        .map(|(source, text)| (*source, text.to_utf8().unwrap()))
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        vec![
            (Source::SessionState, "New state".to_string()),
            (Source::TeamView, "Team".to_string()),
            (Source::StepLimit, "Limit".to_string()),
        ]
    );
    assert_eq!(
        observed.present,
        vec![Source::SessionState, Source::TeamView, Source::StepLimit]
    );
}

#[compio::test]
async fn observation_state_pages_past_untrusted_rows_to_find_older_trusted_observations() {
    let store = support::store();
    let service = Service::new(store.client());
    observe(&service, "evt_deep", 1, "team-view", "Deep team").await;
    insert(
        &store,
        (0..250)
            .map(|index| {
                row(
                    &format!("msg_untrusted_{index}"),
                    "system",
                    1_000 + index,
                    r#"{"text":"Untrusted","metadata":{"contextSource":"session-state"},"time":{"created":1}}"#,
                )
            })
            .collect(),
    );
    let observed = service.observation_state(&id()).unwrap();
    assert_eq!(
        observed.present,
        vec![Source::SessionState, Source::TeamView]
    );
    assert_eq!(
        observed.latest,
        vec![(Source::TeamView, "Deep team".into())]
    );
}

fn skill_row(index: usize) -> Message {
    row(
        &format!("msg_skill_{index}"),
        "skill",
        index as i64,
        &format!(
            r#"{{"skill":"skill-{index}","name":"Skill {index}","text":"guidance","time":{{"created":1}}}}"#
        ),
    )
}

#[test]
fn skill_statuses_retain_chronology_without_decoding_unrelated_assistant_payloads() {
    let store = support::store();
    let _session_index = Service::new(store.client());
    insert(
        &store,
        vec![
            skill_row(0),
            row("msg_irrelevant", "assistant", 1, r#"{"bogus":true}"#),
            row(
                "msg_switch",
                "agent-switched",
                2,
                r#"{"agent":"build","time":{"created":1}}"#,
            ),
        ],
    );
    insert(
        &store,
        (3..=260)
            .map(|seq| {
                row(
                    &format!("msg_unrelated_{seq}"),
                    "assistant",
                    seq,
                    r#"{"bogus":true}"#,
                )
            })
            .collect(),
    );
    let owner = Service::new(store.client());
    let read = store.read_statement(12);
    let service = Service::new(read.client().clone());
    let statuses = service.skills(&id(), &[]).unwrap();
    assert_eq!(read.usage().tables.get("session_message"), None);
    assert_eq!(read.usage().tables.get("session_skill_winner"), Some(&1));
    assert_eq!(owner.skills(&id(), &[]).unwrap(), statuses);
    assert_eq!(read.usage().rows, 1);
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].content.as_str(), Some("guidance"));
    assert_eq!(
        statuses[0].state,
        State::Inactive {
            inactive_reason: "agent_switched".into()
        }
    );
}

#[test]
fn skill_lookup_keeps_malformed_relevant_rows_visible() {
    let store = support::store();
    insert(&store, vec![row("msg_malformed", "assistant", 0, "null")]);
    let service = Service::new(store.client());
    assert!(matches!(
        service.skills(&id(), &[]),
        Err(ycoding_store::Error::Rejected(
            "message data must be an object"
        ))
    ));
    store
        .submit(|tx| MessageTable::put(tx, &row("msg_malformed", "assistant", 0, "{}")))
        .unwrap()
        .wait()
        .unwrap();
    assert!(service.skills(&id(), &[]).unwrap().is_empty());
}

#[test]
fn skill_projection_folds_paged_activations_tool_snapshots_duplicates_and_explicit_deactivations() {
    let store = support::store();
    let service = Service::new(store.client());
    let tool = |already_active: bool, output: &str| {
        format!(
            r#"{{"type":"tool","id":"call_skill","name":"skill","state":{{"status":"completed","input":{{"id":"tool-skill"}},"content":[],"structured":{{"name":"Tool skill","directory":"/skills","output":"{output}","alreadyActive":{already_active}}}}},"time":{{"created":1}}}}"#
        )
    };
    let mut rows = (0..201).map(skill_row).collect::<Vec<_>>();
    rows.push(row(
        "msg_tool_skill",
        "assistant",
        201,
        &assistant(&[tool(false, "tool guidance")]),
    ));
    let mut duplicate = assistant(&[tool(true, "duplicate")]);
    duplicate.insert_str(
        duplicate.len() - 1,
        r#","skillDeactivations":[{"skill":"skill-0","reason":"conflict_resolved"}]"#,
    );
    rows.push(row("msg_duplicate", "assistant", 202, &duplicate));
    insert(&store, rows);
    let statuses = service.skills(&id(), &[]).unwrap();
    assert_eq!(statuses.len(), 202);
    let find = |skill: &str| {
        statuses
            .iter()
            .find(|status| status.id.as_str() == Some(skill))
            .unwrap()
    };
    assert_eq!(
        find("skill-0").state,
        State::Inactive {
            inactive_reason: "conflict_resolved".into()
        }
    );
    let tool_skill = find("tool-skill");
    assert_eq!(tool_skill.content.as_str(), Some("tool guidance"));
    assert_eq!(
        tool_skill.activation_message_id.as_lossless().as_str(),
        Some("msg_tool_skill")
    );
    assert_eq!(tool_skill.state, State::Active);
}

#[path = "session_support/checkpoint.rs"]
mod checkpoint;

fn retained_rows(store: &Store, session: &str, through: i64) -> Vec<String> {
    ycoding_store::session::messages(
        &store.snapshot().unwrap(),
        &session.into(),
        std::ops::Bound::Excluded(through),
        std::ops::Bound::Unbounded,
        ycoding_store::IndexOrder::Ascending,
        None,
        1000,
    )
    .unwrap()
    .into_iter()
    .map(|row| row.record.id.to_utf8().unwrap())
    .collect()
}

fn paged(service: &Service, session: &session::Id, limit: usize) -> Vec<session_message::Info> {
    let mut pages = Vec::new();
    let mut before = None;
    loop {
        let page = service
            .snapshot(
                session,
                limit,
                before.as_deref(),
                &ycoding_core::generation_activity::Service::new(0, 0),
            )
            .unwrap();
        pages.insert(0, page.messages);
        match page.before {
            Some(cursor) => before = Some(cursor),
            None => {
                return pages
                    .into_iter()
                    .flatten()
                    .map(|message| (*message).clone())
                    .collect();
            }
        }
    }
}

#[compio::test]
async fn a_completed_summary_starts_the_model_context_and_hides_no_message() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let scenario = checkpoint::scenario(&client, &service, "ses_main", 1_000).await;
    let session = &scenario.session;
    let found = history_pruning::checkpoint(&store.snapshot().unwrap(), session)
        .unwrap()
        .unwrap();
    assert_eq!(found.through, scenario.through);
    assert_eq!(found.text.as_str(), Some(checkpoint::SUMMARY));
    assert_eq!(found.activated, 1_000);

    let latest = |type_: &str| {
        service
            .latest(session, type_)
            .unwrap()
            .map(|m| message_id(&m))
    };
    assert_eq!(latest("user"), Some(scenario.ids.tail_user.clone()));
    assert_eq!(latest("assistant"), Some(scenario.ids.failed_tail.clone()));
    let retained = retained_rows(&store, "ses_main", scenario.through);
    let all = retained_rows(&store, "ses_main", -1);
    assert_eq!(ids(&service.recent(session, 1_000).unwrap()), all);
    for covered in [
        &scenario.ids.first_user,
        &scenario.ids.fork_target,
        &scenario.ids.covered_user,
        &scenario.ids.boundary,
    ] {
        assert!(!retained.contains(covered));
        assert!(all.contains(covered));
    }
    assert!(service.unsettled_tool_messages(session).unwrap().is_empty());
    let context = service.context(session).unwrap();
    assert_eq!(
        context.first(),
        Some(&history_pruning::checkpoint_message(&found).unwrap().message)
    );
    assert_eq!(ids(&context[1..]), retained);
    assert!(!ids(&context).contains(&scenario.ids.first_user));
}

#[compio::test]
async fn failed_remote_and_changed_checkpoints_keep_the_full_canonical_history() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let full = |name: &str, first: &str| {
        let session = checkpoint::id(name);
        assert!(
            history_pruning::checkpoint(&store.snapshot().unwrap(), &session)
                .unwrap()
                .is_none(),
            "{name}"
        );
        let transcript = service.transcript(&session).unwrap();
        assert_eq!(message_id(&transcript[0]), first, "{name}");
        assert!(
            transcript
                .iter()
                .all(|message| !message_id(message).starts_with("msg_compaction_")),
            "{name}"
        );
        assert_eq!(
            ids(&service.recent(&session, 1000).unwrap()),
            ids(&service.context(&session).unwrap()),
            "{name}"
        );
    };

    for (name, kind) in [
        ("ses_failed", checkpoint::Compaction::Failed),
        ("ses_remote", checkpoint::Compaction::Remote),
    ] {
        checkpoint::session(&client, name);
        let first = checkpoint::user(&service, name, "Only request", 1).await;
        let answer = checkpoint::run(
            &service,
            name,
            "Only answer",
            checkpoint::Outcome::Succeeded,
            1,
        )
        .await;
        checkpoint::compaction(&client, &service, name, &answer, kind, 1).await;
        checkpoint::user(&service, name, "Later request", 1).await;
        full(name, &first);
    }

    let changed = checkpoint::scenario(&client, &service, "ses_changed", 1).await;
    let boundary = changed.ids.boundary.clone();
    client
        .submit(move |tx| {
            let mut row = tx
                .get::<MessageTable>(&checkpoint::key(&boundary))?
                .unwrap();
            let JsonValue::Object(data) = &mut row.data else {
                panic!()
            };
            data.insert("finish".into(), JsonValue::String("length".into()));
            MessageTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    full("ses_changed", &changed.ids.first_user);
}

#[compio::test]
async fn a_compaction_removes_no_earlier_instruction_notice() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let name = "ses_notice_epoch";
    checkpoint::session(&client, name);
    let first = checkpoint::user(&service, name, "Original request", 1).await;
    for (key, hash) in [("initial", "a"), ("before", "b")] {
        checkpoint::publish(
            &service,
            name,
            "session.instructions.updated.2",
            1,
            &format!(r#","delta":{{"core/{key}":"{}"}}"#, hash.repeat(64)),
        )
        .await;
    }
    checkpoint::publish(&service, name, "session.compaction.ended.2", 2,
        &format!(r#","jobID":"cmp_remote_untracked","revision":1,"boundary":{{"messageID":"{first}","seq":1}},"metrics":{{"excludedMessages":1,"excludedParts":1,"inputTokens":10,"retainedTokens":5}}"#)).await;
    checkpoint::publish(
        &service,
        name,
        "session.instructions.updated.2",
        3,
        &format!(r#","delta":{{"core/after":"{}"}}"#, "c".repeat(64)),
    )
    .await;
    let transcript = service.transcript(&checkpoint::id(name)).unwrap();
    assert_eq!(message_id(&transcript[0]), first);
    let notices = transcript[1..]
        .iter()
        .map(|message| match message {
            session_message::Info::System(system) => system.text.to_utf8().unwrap(),
            other => panic!("unexpected message {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        notices,
        [
            "Instructions updated: core/before",
            "Instructions updated: core/after"
        ]
    );
}

#[compio::test]
async fn an_instruction_notice_is_a_history_anchor_only_where_it_is_displayed() {
    use ycoding_core::{generation_activity, session::history::Position};

    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let name = "ses_notice_anchor";
    checkpoint::session(&client, name);
    checkpoint::session(&client, "ses_other_anchor");
    let first = checkpoint::user(&service, name, "first", 1).await;
    for hash in ["a", "b"] {
        checkpoint::publish(
            &service,
            name,
            "session.instructions.updated.2",
            2,
            &format!(r#","delta":{{"core/key":"{}"}}"#, hash.repeat(64)),
        )
        .await;
    }
    let last = checkpoint::user(&service, name, "last", 3).await;
    let activity = generation_activity::Service::new(0, 0);
    let owner = checkpoint::id(name);
    let all = service.snapshot(&owner, 3, None, &activity).unwrap();
    assert_eq!(all.messages.len(), 3);
    let notice = all.messages[1].id().clone();
    let anchor = message_id(&all.messages[1]);
    for (position, expected) in [
        (Position::Before(anchor.clone()), first),
        (Position::After(anchor.clone()), last),
        (Position::Around(notice.clone()), anchor),
    ] {
        let (page, _) = service
            .snapshot_conditional_async(&owner, 1, position, &activity, None)
            .await
            .unwrap();
        assert_eq!(ids(&page.messages), [expected]);
    }
    let other = checkpoint::id("ses_other_anchor");
    let denied = service
        .snapshot_conditional_async(&other, 1, Position::Around(notice), &activity, None)
        .await;
    assert!(matches!(
        denied,
        Err(ycoding_store::Error::Domain {
            kind: "invalid_cursor",
            ..
        })
    ));
}

#[compio::test]
async fn the_transcript_of_a_compacted_session_starts_with_its_first_message() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let scenario = checkpoint::scenario(&client, &service, "ses_main", 1_000).await;
    let session = &scenario.session;
    let transcript = service.transcript(session).unwrap();
    assert_eq!(message_id(&transcript[0]), scenario.ids.first_user);
    assert_eq!(ids(&transcript), retained_rows(&store, "ses_main", -1));
    for limit in [1, 2, 3, 200] {
        assert_eq!(paged(&service, session, limit), transcript, "limit {limit}");
    }
}

#[compio::test]
async fn cursors_and_instruction_notices_cross_a_summary_without_a_gap() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    checkpoint::session(&client, "ses_main");
    for hash in ["a", "b"] {
        checkpoint::publish(
            &service,
            "ses_main",
            "session.instructions.updated.2",
            1,
            &format!(r#","delta":{{"core/before":"{}"}}"#, hash.repeat(64)),
        )
        .await;
    }
    let scenario = checkpoint::scenario(&client, &service, "ses_main", 1).await;
    for hash in ["a", "b"] {
        checkpoint::publish(
            &service,
            "ses_main",
            "session.instructions.updated.2",
            2,
            &format!(r#","delta":{{"core/after":"{}"}}"#, hash.repeat(64)),
        )
        .await;
    }
    let session = &scenario.session;
    let text = |message: &session_message::Info| match message {
        session_message::Info::System(system) => system.text.to_utf8().unwrap(),
        _ => String::new(),
    };
    let transcript = service.transcript(session).unwrap();
    let notices = transcript
        .iter()
        .map(text)
        .filter(|text| text.starts_with("Instructions updated"))
        .collect::<Vec<_>>();
    assert_eq!(
        notices,
        [
            "Instructions updated: core/before",
            "Instructions updated: core/after",
            "Instructions updated: core/after",
        ]
    );
    assert_eq!(
        text(transcript.last().unwrap()),
        "Instructions updated: core/after"
    );
    assert_eq!(paged(&service, session, 2), transcript);
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    let staged = service
        .snapshot_staged_async(session, 100, None, &activity)
        .await
        .unwrap();
    assert!(staged.messages.iter().map(AsRef::as_ref).eq(&transcript));
    assert_eq!(
        staged,
        service.snapshot(session, 100, None, &activity).unwrap()
    );

    let at_floor = service
        .snapshot(
            session,
            2,
            Some(&ycoding_core::session::history::encode_cursor(
                session,
                scenario.through + 1,
            )),
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap();
    assert_eq!(at_floor.messages.len(), 2);
    assert_eq!(
        message_id(at_floor.messages.last().unwrap()),
        scenario.ids.boundary
    );
    assert!(at_floor.before.is_some());
    let covered = service
        .snapshot(
            session,
            2,
            Some(&ycoding_core::session::history::encode_cursor(session, 1)),
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap();
    assert!(covered.messages.is_empty());
    assert!(covered.before.is_none());
    for limit in [0, 201] {
        assert!(
            service
                .snapshot(
                    session,
                    limit,
                    None,
                    &ycoding_core::generation_activity::Service::new(0, 0)
                )
                .is_err()
        );
    }
}
