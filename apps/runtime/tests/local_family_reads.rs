mod connector_support;
mod remote_derived_support;
mod support;

use remote_derived_support::{Fixture, activate, create, message, stop, world};
use support::{Client, session_scope, text, units, wire::*};
use ycoding_core::ycoding_schema::{JsonValue, ObjectEncoder, parse_json, session, stringify_json};
use ycoding_core::ycoding_store::{KeyPart, session::SessionTable, tuple_key};
use ycoding_protocol::v5;
use ycoding_runtime::{Server, standard};

async fn open(fixture: &Fixture) -> (Server, Client) {
    let server = support::start(
        fixture.environment(true).services.clone(),
        standard().unwrap(),
    )
    .await;
    let client = Client::open(server.address(), &[]).await.unwrap();
    (server, client)
}

fn captured(cursor: Option<v5::LosslessString>) -> v5::SessionCapturedChangesListRequest {
    v5::SessionCapturedChangesListRequest {
        payload: v5::SessionCapturedChangesListRequestPayload { cursor },
    }
}

fn economics(ids: &[&str]) -> v5::SessionTeamEconomicsRequest {
    v5::SessionTeamEconomicsRequest {
        payload: v5::SessionTeamEconomicsRequestPayload {
            session_i_ds: v5::SessionTeamEconomicsRequestPayloadSessionIDs {
                items: ids.iter().map(|id| text(id)).collect(),
            },
        },
    }
}

fn activity(ids: &[&str]) -> v5::SessionFamilyActivityRequest {
    v5::SessionFamilyActivityRequest {
        payload: v5::SessionFamilyActivityRequestPayload {
            session_i_ds: v5::SessionFamilyActivityRequestPayloadSessionIDs {
                items: ids.iter().map(|id| text(id)).collect(),
            },
        },
    }
}

fn assistant(content: Vec<JsonValue>, completed: bool) -> String {
    stringify_json(
        &ObjectEncoder::new()
            .field("agent", "build")
            .field(
                "model",
                &parse_json(r#"{"providerID":"fixture","id":"code"}"#).unwrap(),
            )
            .field("content", &content)
            .field(
                "time",
                &if completed {
                    parse_json(r#"{"created":2,"completed":2}"#).unwrap()
                } else {
                    parse_json(r#"{"created":2}"#).unwrap()
                },
            )
            .finish(),
    )
}

fn patch(path: &str) -> JsonValue {
    parse_json(&format!(r#"{{"type":"tool","id":"patch_call","name":"patch","state":{{"status":"completed","input":{{}},"content":[],"structured":{{"files":[{{"file":"{path}","patch":"--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+new\n"}}]}}}},"time":{{"created":1,"completed":2}}}}"#)).unwrap()
}

fn patch_with_content(path: &str, content: &str) -> JsonValue {
    let diff = format!("--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+{content}\n");
    patch_with_diff(path, &diff.into())
}

fn patch_with_diff(path: &str, diff: &ycoding_core::ycoding_schema::LosslessString) -> JsonValue {
    let file = ObjectEncoder::new()
        .field("file", path)
        .field("patch", diff)
        .finish();
    let structured = ObjectEncoder::new()
        .field("files", &JsonValue::Array(vec![file]))
        .finish();
    let state = ObjectEncoder::new()
        .field("status", "completed")
        .field("input", &parse_json("{}").unwrap())
        .field("content", &JsonValue::Array(vec![]))
        .field("structured", &structured)
        .finish();
    ObjectEncoder::new()
        .field("type", "tool")
        .field("id", path)
        .field("name", "patch")
        .field("state", &state)
        .field(
            "time",
            &parse_json(r#"{"created":1,"completed":2}"#).unwrap(),
        )
        .finish()
}

fn launch_child(child: &str) -> JsonValue {
    parse_json(&format!(r#"{{"type":"tool","id":"launch","name":"subagent","state":{{"status":"completed","input":{{}},"content":[],"structured":{{"sessionID":"{}"}}}},"time":{{"created":1,"completed":2}}}}"#, child)).unwrap()
}

#[compio::test]
async fn captured_unavailable_retained_child_never_returns_partial_parent_groups() {
    use prost::{Message, Name};

    let fixture = Fixture::new().await;
    message(
        &fixture.root,
        "launch",
        "assistant",
        1,
        &assistant(vec![patch("parent.rs"), launch_child(&fixture.child)], true),
    )
    .await;
    message(
        &fixture.child,
        "input",
        "user",
        1,
        r#"{"text":"Task","time":{"created":1,"consumed":1}}"#,
    )
    .await;
    message(
        &fixture.child,
        "edit",
        "assistant",
        2,
        &assistant(vec![patch("child.rs")], true),
    )
    .await;
    let (server, mut client) = open(&fixture).await;
    let method = "session.capturedChanges.list";
    let scope = session_scope(&fixture.root);
    let moved = fixture.path.join("child-moved");
    let mut denied = Vec::new();
    let mut restored = Vec::new();
    for _ in 0..2 {
        std::fs::rename(&fixture.child_directory, &moved).unwrap();
        for _ in 0..2 {
            denied.push(
                client
                    .call(method, scope.clone(), captured(None).encode_to_vec())
                    .await,
            );
        }
        std::fs::rename(&moved, &fixture.child_directory).unwrap();
        restored.push(
            client
                .call(method, scope.clone(), captured(None).encode_to_vec())
                .await,
        );
    }
    world()
        .core
        .sessions
        .remove(&session::Id::new(fixture.child.as_str()).unwrap())
        .await
        .unwrap();
    let deleted = client
        .call(method, scope.clone(), captured(None).encode_to_vec())
        .await;
    let absent = client
        .call(method, scope, captured(None).encode_to_vec())
        .await;
    server.shutdown().await.unwrap();
    fixture.close().await;
    for outcome in denied {
        let payload = support::rejected(outcome);
        assert_eq!(payload.type_name, v5::ConnectorError::full_name());
        let failure = v5::ConnectorError::decode(payload.payload.as_slice()).unwrap();
        assert_eq!(failure.code, 5);
        assert_eq!(units(&failure.message), "Session placement is unavailable");
    }
    for outcome in restored {
        let full: v5::SessionCapturedChangesListResult = support::success(outcome);
        assert_eq!(
            full.data
                .items
                .iter()
                .map(|group| units(&group.path))
                .collect::<Vec<_>>(),
            ["parent.rs", "child.rs"]
        );
    }
    let deleted = support::rejected(deleted);
    assert_eq!(
        v5::ConnectorError::decode(deleted.payload.as_slice())
            .unwrap()
            .code,
        5
    );
    let parent: v5::SessionCapturedChangesListResult = support::success(absent);
    assert_eq!(parent.data.items.len(), 1);
    assert_eq!(units(&parent.data.items[0].path), "parent.rs");
}

#[compio::test]
async fn captured_background_prepares_changed_family_before_another_request() {
    #[derive(Clone)]
    struct SummaryTrace(String, async_channel::Sender<String>);

    impl std::io::Write for SummaryTrace {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let line = String::from_utf8_lossy(bytes);
            if line.contains("captured summary built")
                && line.split_whitespace().any(|part| part == self.0)
            {
                let _ = self
                    .1
                    .try_send(std::thread::current().name().unwrap_or_default().to_owned());
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let fixture = Fixture::new().await;
    let (tx, rx) = async_channel::bounded(4);
    let trace = SummaryTrace(format!("session={}", fixture.root), tx);
    tracing_subscriber::fmt()
        .with_ansi(false)
        .without_time()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || trace.clone())
        .try_init()
        .unwrap();
    let launch = launch_child(&fixture.child);
    message(
        &fixture.root,
        "launch",
        "assistant",
        1,
        &assistant(vec![launch], true),
    )
    .await;
    message(
        &fixture.child,
        "input",
        "user",
        1,
        r#"{"text":"Task","time":{"created":1,"consumed":1}}"#,
    )
    .await;
    message(
        &fixture.child,
        "edit",
        "assistant",
        2,
        &assistant(vec![patch("child.rs")], true),
    )
    .await;
    let reads = world().store.read_statement(usize::MAX);
    let mut services = fixture.environment(true).services.clone();
    services.core.as_mut().unwrap().sessions =
        ycoding_core::session::store::Service::new(reads.client().clone());
    let server = support::start(services, standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let scope = session_scope(&fixture.root);
    let method = "session.capturedChanges.list";
    let cold: v5::SessionCapturedChangesListResult =
        ask(&mut client, method, scope.clone(), captured(None)).await;
    assert_eq!(units(&cold.data.items[0].path), "child.rs");
    let first_worker = rx.try_recv().unwrap();
    message(
        &fixture.child,
        "next",
        "assistant",
        3,
        &assistant(vec![patch("new.rs")], true),
    )
    .await;
    let prepared = ycoding_core::exec::timeout(connector_support::WAIT, rx.recv()).await;
    let before = reads.usage().rows;
    let fresh: v5::SessionCapturedChangesListResult =
        ask(&mut client, method, scope, captured(None)).await;
    let reloaded = reads.usage().rows - before;
    server.shutdown().await.unwrap();
    fixture.close().await;
    assert_eq!(fresh.data.items.len(), 2);
    assert_eq!(units(&fresh.data.items[1].path), "new.rs");
    assert_eq!(
        fresh.data.items[1].placement_message_id,
        cold.data.items[0].placement_message_id
    );
    assert!(
        prepared.is_ok(),
        "child change waited for the next read; query read {reloaded} stored rows"
    );
    assert_eq!(reloaded, 0);
    for worker in [first_worker, prepared.unwrap().unwrap()] {
        assert!(
            worker.starts_with("ycoding-projection"),
            "grouped on {worker}"
        );
    }
    assert!(rx.is_empty());
}

#[compio::test]
async fn captured_sparse_history_skips_plain_messages_and_invalidates_same_sequence_edits() {
    use ycoding_core::ycoding_store::session::MessageTable;
    let fixture = Fixture::new().await;
    let root = fixture.root.clone();
    let step = format!("msg_{root}_edit");
    let placement = format!("msg_{root}_reply_510");
    let key = tuple_key(&[KeyPart::String(&step.as_str().into())]);
    world()
        .store
        .submit(move |tx| {
            let plain = assistant(vec![], true);
            for seq in 1..=512 {
                let row = match seq {
                    256 => support::message(
                        &root,
                        &step,
                        "assistant",
                        seq,
                        &assistant(vec![patch("before.rs")], true),
                    ),
                    511 => support::message(
                        &root,
                        &format!("msg_{root}_next"),
                        "user",
                        seq,
                        r#"{"text":"next","time":{"created":511}}"#,
                    ),
                    _ => support::message(
                        &root,
                        &format!("msg_{root}_reply_{seq}"),
                        "assistant",
                        seq,
                        &plain,
                    ),
                };
                MessageTable::insert(tx, &row)?;
            }
            ycoding_core::ycoding_store::session::reserve_sequence(tx, &root.into(), 512)
        })
        .unwrap()
        .await
        .unwrap();
    let reads = world().store.read_statement(usize::MAX);
    let mut services = fixture.environment(true).services.clone();
    services.core.as_mut().unwrap().sessions =
        ycoding_core::session::store::Service::new(reads.client().clone());
    let server = support::start(services, standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let mut counts = Vec::new();
    let mut paths = Vec::new();
    for changed in [false, true] {
        if changed {
            let key = key.clone();
            world()
                .store
                .submit(move |tx| {
                    let mut row = tx.get::<MessageTable>(&key)?.unwrap();
                    row.data = parse_json(&assistant(vec![patch("after.rs")], true)).unwrap();
                    MessageTable::put(tx, &row)
                })
                .unwrap()
                .await
                .unwrap();
        }
        let before = reads.usage().rows;
        let result: v5::SessionCapturedChangesListResult = ask(
            &mut client,
            "session.capturedChanges.list",
            session_scope(&fixture.root),
            captured(None),
        )
        .await;
        counts.push(reads.usage().rows - before);
        assert_eq!(result.data.items.len(), 1);
        assert_eq!(units(&result.data.items[0].placement_message_id), placement);
        paths.push(units(&result.data.items[0].path));
    }
    server.shutdown().await.unwrap();
    fixture.close().await;
    assert!(
        counts.iter().all(|count| *count < 32),
        "stored rows: {counts:?}, paths: {paths:?}"
    );
    assert_eq!(paths, ["before.rs", "after.rs"]);
}

#[compio::test]
async fn captured_changed_owner_reuses_unmodified_turns_and_invalidates_the_old_cursor() {
    use ycoding_core::ycoding_store::session::MessageTable;
    let fixture = Fixture::new().await;
    let owner = fixture.root.clone();
    world()
        .store
        .submit(move |tx| {
            for n in 1..=110 {
                let seq = n * 2;
                MessageTable::insert(
                    tx,
                    &support::message(
                        &owner,
                        &format!("msg_{owner}_u{n}"),
                        "user",
                        seq - 1,
                        r#"{"text":"input","time":{"created":1}}"#,
                    ),
                )?;
                MessageTable::insert(
                    tx,
                    &support::message(
                        &owner,
                        &format!("msg_{owner}_a{n}"),
                        "assistant",
                        seq,
                        &assistant(vec![patch(&format!("file{n}.rs"))], true),
                    ),
                )?;
            }
            ycoding_core::ycoding_store::session::reserve_sequence(tx, &owner.into(), 220)
        })
        .unwrap()
        .await
        .unwrap();
    let reads = world().store.read_statement(usize::MAX);
    let mut services = fixture.environment(true).services.clone();
    services.core.as_mut().unwrap().sessions =
        ycoding_core::session::store::Service::new(reads.client().clone());
    let server = support::start(services, standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let scope = session_scope(&fixture.root);
    let method = "session.capturedChanges.list";
    let first: v5::SessionCapturedChangesListResult =
        ask(&mut client, method, scope.clone(), captured(None)).await;
    assert_eq!(first.data.items.len(), 100);
    let cursor = first.cursor.unwrap().next;
    let before = reads.usage().rows;
    message(
        &fixture.root,
        "ignored",
        "synthetic",
        221,
        r#"{"text":"irrelevant","metadata":{"kind":"notice"},"time":{"created":221}}"#,
    )
    .await;
    let same: v5::SessionCapturedChangesListResult =
        ask(&mut client, method, scope.clone(), captured(cursor.clone())).await;
    assert_eq!(same.data.items.len(), 10);
    let no_op_reads = reads.usage().rows - before;
    let owner = fixture.root.clone();
    world()
        .store
        .submit(move |tx| {
            MessageTable::put(
                tx,
                &support::message(
                    &owner,
                    &format!("msg_{owner}_a105"),
                    "assistant",
                    210,
                    &assistant(vec![patch("changed.rs")], true),
                ),
            )
        })
        .unwrap()
        .await
        .unwrap();
    let before = reads.usage().rows;
    let stale: v5::ConnectorError =
        refuse(&mut client, method, scope.clone(), captured(cursor)).await;
    assert_eq!(stale.code, 1);
    let current: v5::SessionCapturedChangesListResult =
        ask(&mut client, method, scope.clone(), captured(None)).await;
    assert_eq!(current.data, first.data);
    let rest: v5::SessionCapturedChangesListResult = ask(
        &mut client,
        method,
        scope.clone(),
        captured(current.cursor.clone().unwrap().next),
    )
    .await;
    assert_eq!(units(&rest.data.items[4].path), "changed.rs");
    let edit_reads = reads.usage().rows - before;
    let previous_page = current;
    message(
        &fixture.root,
        "final",
        "assistant",
        222,
        &assistant(vec![], true),
    )
    .await;
    let current: v5::SessionCapturedChangesListResult =
        ask(&mut client, method, scope.clone(), captured(None)).await;
    let tail: v5::SessionCapturedChangesListResult = ask(
        &mut client,
        method,
        scope.clone(),
        captured(current.cursor.unwrap().next),
    )
    .await;
    assert_eq!(
        units(&tail.data.items[9].placement_message_id),
        format!("msg_{}_final", fixture.root)
    );
    let owner = fixture.root.clone();
    world()
        .store
        .submit(move |tx| {
            tx.delete::<MessageTable>(&tuple_key(&[KeyPart::String(
                &format!("msg_{owner}_final").into(),
            )]))
        })
        .unwrap()
        .await
        .unwrap();
    let restored: v5::SessionCapturedChangesListResult =
        ask(&mut client, method, scope.clone(), captured(None)).await;
    assert_eq!(restored, previous_page);
    let owner = fixture.root.clone();
    world()
        .store
        .submit(move |tx| {
            tx.delete::<MessageTable>(&tuple_key(&[KeyPart::String(
                &format!("msg_{owner}_u105").into(),
            )]))
        })
        .unwrap()
        .await
        .unwrap();
    let merged: v5::SessionCapturedChangesListResult =
        ask(&mut client, method, scope.clone(), captured(None)).await;
    let tail: v5::SessionCapturedChangesListResult = ask(
        &mut client,
        method,
        scope,
        captured(merged.cursor.unwrap().next),
    )
    .await;
    assert_eq!(tail.data.items.len(), 10);
    assert_eq!(units(&tail.data.items[3].path), "file104.rs");
    assert_eq!(
        tail.data.items[3].placement_message_id,
        tail.data.items[4].placement_message_id
    );
    server.shutdown().await.unwrap();
    fixture.close().await;
    assert!(
        no_op_reads < 32 && edit_reads < 32,
        "unchanged {no_op_reads}, edited {edit_reads} stored rows"
    );
}

#[compio::test]
async fn captured_sparse_child_boundaries_route_launch_send_and_answer_to_distinct_turns() {
    let fixture = Fixture::new().await;
    let root = &fixture.root;
    let child = &fixture.child;
    let user = r#"{"text":"Input","time":{"created":1,"consumed":1}}"#;
    for (seq, action) in [(1, "launch"), (3, "send"), (5, "answer")] {
        message(root, &format!("user_{seq}"), "user", seq, user).await;
        let tool = if action == "launch" {
            parse_json(&format!(r#"{{"type":"tool","id":"launch","name":"subagent","state":{{"status":"completed","input":{{}},"content":[],"structured":{{"sessionID":"{child}"}}}},"time":{{"created":1,"completed":2}}}}"#)).unwrap()
        } else {
            parse_json(&format!(r#"{{"type":"tool","id":"{action}","name":"subagent_control","state":{{"status":"completed","input":{{"questionID":"q_one"}},"content":[],"structured":{{"action":"{action}","task":{{"sessionID":"{child}"}}}}}},"time":{{"created":1,"completed":2}}}}"#)).unwrap()
        };
        message(
            root,
            action,
            "assistant",
            seq + 1,
            &assistant(vec![tool], true),
        )
        .await;
    }
    message(child, "first", "user", 1, user).await;
    let send = ycoding_core::session::orchestration::send_message_id(
        root,
        &format!("msg_{root}_send"),
        "send",
    );
    let sent = support::message(
        child,
        send.as_lossless().as_str().unwrap(),
        "synthetic",
        3,
        r#"{"text":"Parent message","metadata":{"source":"subagent_parent","kind":"message"},"time":{"created":3}}"#,
    );
    world()
        .store
        .submit(move |tx| ycoding_core::ycoding_store::session::MessageTable::insert(tx, &sent))
        .unwrap()
        .await
        .unwrap();
    message(child, "answer", "synthetic", 5,
        r#"{"text":"Answer","metadata":{"kind":"answer","questionID":"q_one"},"time":{"created":5}}"#).await;
    message(child, "unclaimed", "user", 7, user).await;
    for (seq, name) in [(2, "launch"), (4, "send"), (6, "answer"), (8, "unclaimed")] {
        message(
            child,
            &format!("edit_{seq}"),
            "assistant",
            seq,
            &assistant(vec![patch(name)], true),
        )
        .await;
    }
    let (server, mut client) = open(&fixture).await;
    let result: v5::SessionCapturedChangesListResult = ask(
        &mut client,
        "session.capturedChanges.list",
        session_scope(root),
        captured(None),
    )
    .await;
    server.shutdown().await.unwrap();
    assert_eq!(
        result
            .data
            .items
            .iter()
            .map(|group| (units(&group.path), units(&group.placement_message_id)))
            .collect::<Vec<_>>(),
        ["launch", "send", "answer"]
            .map(|action| (action.to_owned(), format!("msg_{root}_{action}")))
    );
    fixture.close().await;
}

#[compio::test]
async fn captured_large_diff_and_capped_group_are_available_over_wire() {
    let fixture = Fixture::new().await;
    let content = "x".repeat(70_000);
    let mut lone_diff = "--- /dev/null\n+++ b/lone.txt\n@@ -0,0 +1 @@\n+"
        .encode_utf16()
        .collect::<Vec<_>>();
    lone_diff.extend([0xd800, 10]);
    message(
        &fixture.root,
        "patch",
        "assistant",
        1,
        &assistant(
            vec![
                patch_with_content("large.txt", &content),
                patch_with_content("capped.txt", &"x".repeat(520_000)),
                patch_with_diff(
                    "lone.txt",
                    &ycoding_core::ycoding_schema::LosslessString::from_utf16(lone_diff.clone()),
                ),
            ],
            true,
        ),
    )
    .await;
    let (server, mut client) = open(&fixture).await;
    let result: v5::SessionCapturedChangesListResult = ask(
        &mut client,
        "session.capturedChanges.list",
        session_scope(&fixture.root),
        captured(None),
    )
    .await;
    assert_eq!(result.data.items.len(), 3);
    let large = &result.data.items[0];
    assert_eq!(units(&large.path), "large.txt");
    assert_eq!(
        units(&large.files.items[0].diff),
        format!("--- /dev/null\n+++ b/large.txt\n@@ -0,0 +1 @@\n+{content}\n")
    );
    assert_eq!(large.files.items[0].unavailable, None);
    let capped = &result.data.items[1];
    assert_eq!(units(&capped.path), "capped.txt");
    assert_eq!(capped.files.items[0].unavailable, Some(true));
    assert_eq!(units(&capped.files.items[0].diff), "");
    let lone = &result.data.items[2];
    assert_eq!(units(&lone.path), "lone.txt");
    assert_eq!(
        ycoding_protocol::decode_lossless(&lone.files.items[0].diff, usize::MAX).unwrap(),
        lone_diff
    );
    assert!(result.cursor.is_none());
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn captured_pages_obey_utf16_array_limits_and_keep_an_oversize_first_group() {
    const LIMIT: usize = 512_000;
    for (target, oversize_first, first_count) in
        [(LIMIT, false, 2), (LIMIT + 1, false, 1), (LIMIT, true, 1)]
    {
        let fixture = Fixture::new().await;
        let placement = format!("msg_{}_patch", fixture.root);
        let first_path = "first.txt";
        let second_path = "é😀.txt";
        let diff = |path: &str, content: &str| {
            format!("--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+{content}\n")
        };
        let json_group = |path: &str, contents: &[String]| {
            let files = contents
                .iter()
                .map(|content| {
                    ObjectEncoder::new()
                        .field("diff", diff(path, content).as_str())
                        .field("path", path)
                        .field("additions", &1.0)
                        .field("deletions", &0.0)
                        .field("status", "created")
                        .finish()
                })
                .collect();
            ObjectEncoder::new()
                .field("placementMessageID", placement.as_str())
                .field("path", path)
                .field("additions", &(contents.len() as f64))
                .field("deletions", &0.0)
                .field("status", "created")
                .field("files", &JsonValue::Array(files))
                .finish()
        };
        let base = vec!["base".to_owned()];
        let mut large = vec!["é😀\"\\".to_owned(); 9];
        let initial = if oversize_first {
            stringify_json(&json_group(first_path, &large))
                .encode_utf16()
                .count()
        } else {
            stringify_json(&JsonValue::Array(vec![
                json_group(first_path, &base),
                json_group(second_path, &large),
            ]))
            .encode_utf16()
            .count()
        };
        let padding = target - initial;
        for (index, content) in large.iter_mut().enumerate() {
            content.push_str(&"x".repeat(padding / 9 + usize::from(index < padding % 9)));
        }
        let (first_content, second_content) = if oversize_first {
            (large, base)
        } else {
            (base, large)
        };
        let tool = |path: &str, content: &str| {
            let file = ObjectEncoder::new()
                .field("file", path)
                .field("patch", diff(path, content).as_str())
                .finish();
            let structured = ObjectEncoder::new()
                .field("files", &JsonValue::Array(vec![file]))
                .finish();
            let state = ObjectEncoder::new()
                .field("status", "completed")
                .field("input", &parse_json("{}").unwrap())
                .field("content", &JsonValue::Array(vec![]))
                .field("structured", &structured)
                .finish();
            ObjectEncoder::new()
                .field("type", "tool")
                .field("id", path)
                .field("name", "patch")
                .field("state", &state)
                .field(
                    "time",
                    &parse_json(r#"{"created":1,"completed":2}"#).unwrap(),
                )
                .finish()
        };
        message(
            &fixture.root,
            "patch",
            "assistant",
            1,
            &assistant(
                first_content
                    .iter()
                    .map(|content| tool(first_path, content))
                    .chain(
                        second_content
                            .iter()
                            .map(|content| tool(second_path, content)),
                    )
                    .collect(),
                true,
            ),
        )
        .await;
        let (server, mut client) = open(&fixture).await;
        let scope = session_scope(&fixture.root);
        let first: v5::SessionCapturedChangesListResult = ask(
            &mut client,
            "session.capturedChanges.list",
            scope.clone(),
            captured(None),
        )
        .await;
        assert_eq!(first.data.items.len(), first_count);
        assert_eq!(units(&first.data.items[0].path), first_path);
        assert_eq!(first.data.items[0].files.items.len(), first_content.len());
        for (file, content) in first.data.items[0].files.items.iter().zip(&first_content) {
            assert_eq!(units(&file.diff), diff(first_path, content));
        }
        if first_count == 1 {
            let second: v5::SessionCapturedChangesListResult = ask(
                &mut client,
                "session.capturedChanges.list",
                scope,
                captured(first.cursor.unwrap().next),
            )
            .await;
            assert_eq!(second.data.items.len(), 1);
            assert_eq!(units(&second.data.items[0].path), second_path);
            assert_eq!(second.data.items[0].files.items.len(), second_content.len());
            for (file, content) in second.data.items[0].files.items.iter().zip(&second_content) {
                assert_eq!(units(&file.diff), diff(second_path, content));
            }
            assert!(second.cursor.is_none());
        } else {
            assert_eq!(units(&first.data.items[1].path), second_path);
            assert_eq!(first.data.items[1].files.items.len(), second_content.len());
            for (file, content) in first.data.items[1].files.items.iter().zip(&second_content) {
                assert_eq!(units(&file.diff), diff(second_path, content));
            }
            assert!(first.cursor.is_none());
        }
        server.shutdown().await.unwrap();
        fixture.close().await;
    }
}

#[compio::test]
async fn local_captured_changes_read_retained_family_history_and_bind_cursors_to_the_projection() {
    let fixture = Fixture::new().await;
    message(
        &fixture.root,
        "input",
        "user",
        1,
        r#"{"text":"Task","time":{"created":1,"consumed":1}}"#,
    )
    .await;
    let launch = launch_child(&fixture.child);
    let mut content = (0..100)
        .map(|index| patch(&format!("file{index}.txt")))
        .collect::<Vec<_>>();
    content.push(launch);
    message(
        &fixture.root,
        "launch",
        "assistant",
        2,
        &assistant(content, true),
    )
    .await;
    message(
        &fixture.child,
        "input",
        "user",
        1,
        r#"{"text":"Child task","time":{"created":1,"consumed":1}}"#,
    )
    .await;
    message(
        &fixture.child,
        "patch",
        "assistant",
        2,
        &assistant(vec![patch("child.txt")], true),
    )
    .await;
    message(
        &fixture.other,
        "patch",
        "assistant",
        1,
        &assistant(vec![patch("foreign.txt")], true),
    )
    .await;
    let (server, mut client) = open(&fixture).await;
    let scope = session_scope(&fixture.root);
    let first: v5::SessionCapturedChangesListResult = ask(
        &mut client,
        "session.capturedChanges.list",
        scope.clone(),
        captured(None),
    )
    .await;
    assert_eq!(first.data.items.len(), 100);
    assert_eq!(units(&first.data.items[0].path), "file0.txt");
    assert!(first.data.items.iter().all(|group| group.additions == 1
        && group.deletions == 0
        && group.status == 1
        && units(&group.placement_message_id) == format!("msg_{}_launch", fixture.root)));
    let cursor = first.cursor.unwrap().next.unwrap();
    message(
        &fixture.root,
        "progress",
        "user",
        3,
        r#"{"text":"Progress","time":{"created":3,"consumed":3}}"#,
    )
    .await;
    world()
        .core
        .sessions
        .publish(ycoding_core::ycoding_store::session::NewEvent {
            id: format!("evt_{}_file_change", fixture.root).into(),
            aggregate_id: fixture.root.as_str().into(),
            created: 3,
            type_: "session.file-change.recorded.1".into(),
            data: parse_json(&format!(r#"{{"sessionID":"{}","change":{{"path":"progress.txt","patch":"--- /dev/null\n+++ b/progress.txt\n@@ -0,0 +1 @@\n+new\n","additions":1,"deletions":0}}}}"#, fixture.root)).unwrap(),
        })
        .await
        .unwrap();
    let next: v5::SessionCapturedChangesListResult = ask(
        &mut client,
        "session.capturedChanges.list",
        scope.clone(),
        captured(Some(cursor.clone())),
    )
    .await;
    assert_eq!(next.data.items.len(), 1);
    assert!(next.cursor.is_none());
    let child = &next.data.items[0];
    assert_eq!(units(&child.path), "child.txt");
    assert_eq!(
        units(&child.placement_message_id),
        format!("msg_{}_launch", fixture.root)
    );
    assert_eq!(
        units(&child.files.items[0].diff),
        "--- /dev/null\n+++ b/child.txt\n@@ -0,0 +1 @@\n+new\n"
    );
    let own: v5::SessionCapturedChangesListResult = ask(
        &mut client,
        "session.capturedChanges.list",
        session_scope(&fixture.child),
        captured(None),
    )
    .await;
    assert_eq!(own.data.items.len(), 1);
    assert_eq!(
        units(&own.data.items[0].placement_message_id),
        format!("msg_{}_patch", fixture.child)
    );
    let foreign: v5::ConnectorError = refuse(
        &mut client,
        "session.capturedChanges.list",
        session_scope(&fixture.other),
        captured(Some(cursor.clone())),
    )
    .await;
    assert_eq!(foreign.code, 1);
    message(
        &fixture.root,
        "changed",
        "assistant",
        5,
        &assistant(vec![patch("changed.txt")], true),
    )
    .await;
    let stale: v5::ConnectorError = refuse(
        &mut client,
        "session.capturedChanges.list",
        scope,
        captured(Some(cursor)),
    )
    .await;
    assert_eq!(stale.code, 1);
    assert_eq!(
        units(&stale.message),
        "Captured change cursor is invalid or stale"
    );
    let restarted: v5::SessionCapturedChangesListResult = ask(
        &mut client,
        "session.capturedChanges.list",
        session_scope(&fixture.root),
        captured(None),
    )
    .await;
    assert_eq!(restarted.data.items.len(), 100);
    let remainder: v5::SessionCapturedChangesListResult = ask(
        &mut client,
        "session.capturedChanges.list",
        session_scope(&fixture.root),
        captured(restarted.cursor.unwrap().next),
    )
    .await;
    assert_eq!(remainder.data.items.len(), 2);
    assert_eq!(units(&remainder.data.items[1].path), "changed.txt");
    assert!(remainder.cursor.is_none());
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn local_economics_reads_selected_core_totals_and_preserves_unreported_diagnostics() {
    let fixture = Fixture::new().await;
    let root = fixture.root.clone();
    world()
        .store
        .submit(move |tx| {
            let mut row = tx
                .get::<SessionTable>(&tuple_key(&[KeyPart::String(&root.as_str().into())]))?
                .unwrap();
            row.cost = 1.25;
            row.tokens_input = 100;
            row.tokens_output = 10;
            row.tokens_reasoning = 2;
            row.tokens_cache_read = 50;
            row.tokens_cache_write = 5;
            SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    message(&fixture.root, "measured", "assistant", 1, r#"{"agent":"build","model":{"providerID":"fixture","id":"code"},"content":[],"time":{"created":1,"completed":2},"tokens":{"input":10,"output":2,"reasoning":1,"cache":{"read":3,"write":4}},"diagnostics":{"contextLimit":100,"providerCache":{"mechanism":"provider-reported","readReported":false,"writeReported":true}}}"#).await;
    let (server, mut client) = open(&fixture).await;
    let result: v5::SessionTeamEconomicsResult = ask(
        &mut client,
        "session.team.economics",
        session_scope(&fixture.root),
        economics(&[&fixture.child, &fixture.root]),
    )
    .await;
    assert_eq!(result.data.items.len(), 2);
    let child = &result.data.items[0];
    assert_eq!(units(&child.session_id), fixture.child);
    assert_eq!(child.cost, 0.0);
    assert!(
        child.context_total.is_none()
            && child.context_limit.is_none()
            && child.cache_hit_ratio.is_none()
            && child.cache_read.is_none()
            && child.cache_write.is_none()
    );
    let root = &result.data.items[1];
    assert_eq!(units(&root.session_id), fixture.root);
    assert_eq!(root.cost, 1.25);
    assert_eq!(
        (root.tokens.input, root.tokens.output, root.tokens.reasoning),
        (100.0, 10.0, 2.0)
    );
    assert_eq!(
        (root.tokens.cache.read, root.tokens.cache.write),
        (50.0, 5.0)
    );
    assert_eq!(
        (root.context_total, root.context_limit),
        (Some(20.0), Some(100.0))
    );
    assert!(root.cache_read.is_none() && root.cache_hit_ratio.is_none());
    assert_eq!(root.cache_write, Some(4.0));
    let root_only: v5::SessionTeamEconomicsResult = ask(
        &mut client,
        "session.team.economics",
        session_scope(&fixture.root),
        economics(&[&fixture.root]),
    )
    .await;
    assert_eq!(root_only.data.items, vec![root.clone()]);
    message(&fixture.child, "usage_only", "assistant", 1, r#"{"agent":"build","model":{"providerID":"antigravity","id":"gemini-4-neon"},"content":[],"time":{"created":1,"completed":2},"tokens":{"input":10,"output":2,"reasoning":1,"cache":{"read":3,"write":4}},"diagnostics":{"contextLimit":100,"providerCache":{"mechanism":"provider-reported","readReported":true,"writeReported":true}}}"#).await;
    let usage_only: v5::SessionTeamEconomicsResult = ask(
        &mut client,
        "session.team.economics",
        session_scope(&fixture.root),
        economics(&[&fixture.child]),
    )
    .await;
    let child = &usage_only.data.items[0];
    assert!(child.context_total.is_none() && child.context_limit.is_none());
    assert_eq!(child.cache_hit_ratio, Some(3.0 / 17.0));
    assert_eq!(
        (child.cache_read, child.cache_write),
        (Some(3.0), Some(4.0))
    );
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn local_activity_uses_each_members_execution_and_omits_idle_activity() {
    let fixture = Fixture::new().await;
    let (server, mut client) = open(&fixture).await;
    let root_only: v5::SessionFamilyActivityResult = ask(
        &mut client,
        "session.family.activity",
        session_scope(&fixture.root),
        activity(&[]),
    )
    .await;
    assert_eq!(root_only.data.items.len(), 1);
    assert_eq!(units(&root_only.data.items[0].session_id), fixture.root);
    assert!(!root_only.data.items[0].executing && root_only.data.items[0].activity.is_none());
    assert!(root_only.data.items[0].execution_id.is_none());
    message(&fixture.child, "running", "assistant", 1, &assistant(vec![parse_json(r#"{"type":"tool","id":"read_call","name":"read","state":{"status":"running","input":{"path":"/private/synthetic/code.ts"},"structured":{},"content":[]},"time":{"created":1}}"#).unwrap()], false)).await;
    activate(&fixture.child).await;
    let running: v5::SessionFamilyActivityResult = ask(
        &mut client,
        "session.family.activity",
        session_scope(&fixture.root),
        activity(&[&fixture.child]),
    )
    .await;
    assert_eq!(running.data.items.len(), 2);
    assert!(!running.data.items[0].executing && running.data.items[0].activity.is_none());
    let child = &running.data.items[1];
    assert_eq!(units(&child.session_id), fixture.child);
    assert!(child.executing);
    assert!(
        running
            .data
            .items
            .iter()
            .all(|member| member.execution_id.is_none())
    );
    let action = child.activity.as_ref().unwrap();
    assert_eq!((action.kind, action.room), (1, 1));
    assert_eq!(units(&action.text), "Reading code.ts");
    stop(&fixture.child).await;
    let idle: v5::SessionFamilyActivityResult = ask(
        &mut client,
        "session.family.activity",
        session_scope(&fixture.root),
        activity(&[&fixture.child]),
    )
    .await;
    assert!(
        idle.data
            .items
            .iter()
            .all(|member| !member.executing && member.activity.is_none())
    );
    server.shutdown().await.unwrap();
    fixture.close().await;
}

async fn current_execution(client: &mut Client, root: &str) -> Option<v5::LosslessString> {
    let page: v5::SessionFamilyActivityResult = ask(
        client,
        "session.family.activity",
        session_scope(root),
        activity(&[]),
    )
    .await;
    let [row] = page.data.items.as_slice() else {
        panic!("expected only the selected root")
    };
    assert_eq!(units(&row.session_id), root);
    assert_eq!(row.executing, row.execution_id.is_some());
    row.execution_id.clone()
}

#[compio::test]
async fn reviewed_interrupt_only_signals_the_selected_execution_once_across_reconnects() {
    let fixture = Fixture::new().await;
    let (server, mut client) = open(&fixture).await;
    let root = &fixture.root;
    let id = session::Id::new(root.as_str()).unwrap();
    let execution = world().core.execution;
    activate(&fixture.child).await;
    activate(&fixture.other).await;
    activate(root).await;
    let first = current_execution(&mut client, root).await.unwrap();
    assert!((1..=128).contains(&units(&first).encode_utf16().count()));
    assert_eq!(
        current_execution(&mut client, root).await.as_ref(),
        Some(&first)
    );
    drop(client);
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    assert_eq!(
        current_execution(&mut client, root).await.as_ref(),
        Some(&first)
    );
    stop(root).await;
    execution.request_resume(&id).await.unwrap();
    let next = current_execution(&mut client, root).await.unwrap();
    assert_ne!(first, next);
    let foreign = current_execution(&mut client, &fixture.other)
        .await
        .unwrap();
    let mut services = fixture.environment(true).services.clone();
    services.identity.source_epoch = "different-source".into();
    let peer = support::start(services, standard().unwrap()).await;
    let mut alternate = Client::open(peer.address(), &[]).await.unwrap();
    let another_source = current_execution(&mut alternate, root).await.unwrap();
    drop(alternate);
    peer.shutdown().await.unwrap();
    let reviewed = |token, signal_only| v5::SessionInterruptRequest {
        params: v5::SessionInterruptRequestParams {
            session_id: text(root),
            signal_only,
            expected_execution_id: Some(token),
        },
    };
    for (token, signal) in [
        (first, Some(true)),
        (foreign.clone(), Some(true)),
        (another_source, Some(true)),
        (next.clone(), None),
        (next.clone(), Some(false)),
    ] {
        let _: v5::InvalidRequestError = refuse(
            &mut client,
            "session.interrupt",
            session_scope(root),
            reviewed(token, signal),
        )
        .await;
        assert_eq!(
            current_execution(&mut client, root).await.as_ref(),
            Some(&next)
        );
    }
    let _: v5::SessionInterruptResult = ask(
        &mut client,
        "session.interrupt",
        session_scope(root),
        reviewed(next.clone(), Some(true)),
    )
    .await;
    ycoding_core::exec::timeout(connector_support::WAIT, execution.await_idle(&id))
        .await
        .unwrap();
    assert!(current_execution(&mut client, root).await.is_none());
    execution.request_resume(&id).await.unwrap();
    let successor = current_execution(&mut client, root).await.unwrap();
    assert_ne!(next, successor);
    let _: v5::InvalidRequestError = refuse(
        &mut client,
        "session.interrupt",
        session_scope(root),
        reviewed(next, Some(true)),
    )
    .await;
    assert_eq!(current_execution(&mut client, root).await, Some(successor));
    assert_eq!(
        current_execution(&mut client, &fixture.other).await,
        Some(foreign)
    );
    assert!(execution.is_active(&session::Id::new(fixture.child.as_str()).unwrap()));
    stop(root).await;
    stop(&fixture.other).await;
    stop(&fixture.child).await;
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn local_family_reads_reject_unknown_deleted_foreign_and_unavailable_placement() {
    let fixture = Fixture::new().await;
    let (server, mut client) = open(&fixture).await;
    for owner in ["ses_local_missing", &fixture.child] {
        if owner == fixture.child {
            world()
                .core
                .sessions
                .remove(&session::Id::new(owner).unwrap())
                .await
                .unwrap();
        }
        let changes: v5::ConnectorError = refuse(
            &mut client,
            "session.capturedChanges.list",
            session_scope(owner),
            captured(None),
        )
        .await;
        let costs: v5::ConnectorError = refuse(
            &mut client,
            "session.team.economics",
            session_scope(owner),
            economics(&[owner]),
        )
        .await;
        let actions: v5::ConnectorError = refuse(
            &mut client,
            "session.family.activity",
            session_scope(owner),
            activity(&[]),
        )
        .await;
        assert_eq!((changes.code, costs.code, actions.code), (5, 5, 5));
    }
    let direct = format!("{}_direct", fixture.root);
    let grandchild = format!("{}_nested", fixture.root);
    let btw = format!("{}_btw", fixture.root);
    create(
        &direct,
        &fixture.project,
        &fixture.child_directory,
        Some(&fixture.root),
        "build",
    )
    .await;
    create(
        &grandchild,
        &fixture.project,
        &fixture.child_directory,
        Some(&direct),
        "build",
    )
    .await;
    create(
        &btw,
        &fixture.project,
        &fixture.directory,
        Some(&fixture.root),
        "btw",
    )
    .await;
    for owner in [&fixture.other, &grandchild] {
        let costs: v5::ConnectorError = refuse(
            &mut client,
            "session.team.economics",
            session_scope(&fixture.root),
            economics(&[owner]),
        )
        .await;
        let actions: v5::ConnectorError = refuse(
            &mut client,
            "session.family.activity",
            session_scope(&fixture.root),
            activity(&[owner]),
        )
        .await;
        assert_eq!((costs.code, actions.code), (12, 5));
    }
    let side: v5::ConnectorError = refuse(
        &mut client,
        "session.team.economics",
        session_scope(&fixture.root),
        economics(&[&btw]),
    )
    .await;
    assert_eq!(side.code, 12);
    let side_activity: v5::SessionFamilyActivityResult = ask(
        &mut client,
        "session.family.activity",
        session_scope(&fixture.root),
        activity(&[&btw]),
    )
    .await;
    assert_eq!(units(&side_activity.data.items[1].session_id), btw);
    let root_cost: v5::ConnectorError = refuse(
        &mut client,
        "session.team.economics",
        session_scope(&direct),
        economics(&[&direct]),
    )
    .await;
    let root_activity: v5::ConnectorError = refuse(
        &mut client,
        "session.family.activity",
        session_scope(&direct),
        activity(&[]),
    )
    .await;
    assert_eq!((root_cost.code, root_activity.code), (12, 5));
    let repeated_cost: v5::ConnectorError = refuse(
        &mut client,
        "session.team.economics",
        session_scope(&fixture.root),
        economics(&[&direct, &direct]),
    )
    .await;
    let repeated_activity: v5::ConnectorError = refuse(
        &mut client,
        "session.family.activity",
        session_scope(&fixture.root),
        activity(&[&direct, &direct]),
    )
    .await;
    assert_eq!((repeated_cost.code, repeated_activity.code), (1, 1));
    let root_in_children: v5::ConnectorError = refuse(
        &mut client,
        "session.family.activity",
        session_scope(&fixture.root),
        activity(&[&fixture.root]),
    )
    .await;
    assert_eq!(root_in_children.code, 5);
    std::fs::rename(&fixture.path, fixture.path.with_extension("moved")).unwrap();
    let changes: v5::ConnectorError = refuse(
        &mut client,
        "session.capturedChanges.list",
        session_scope(&fixture.root),
        captured(None),
    )
    .await;
    let costs: v5::ConnectorError = refuse(
        &mut client,
        "session.team.economics",
        session_scope(&fixture.root),
        economics(&[&fixture.root]),
    )
    .await;
    let actions: v5::ConnectorError = refuse(
        &mut client,
        "session.family.activity",
        session_scope(&fixture.root),
        activity(&[]),
    )
    .await;
    assert_eq!((changes.code, costs.code, actions.code), (5, 5, 5));
    std::fs::rename(fixture.path.with_extension("moved"), &fixture.path).unwrap();
    std::fs::rename(fixture.path.join("child"), fixture.path.join("child-moved")).unwrap();
    let costs: v5::ConnectorError = refuse(
        &mut client,
        "session.team.economics",
        session_scope(&fixture.root),
        economics(&[&direct]),
    )
    .await;
    let actions: v5::ConnectorError = refuse(
        &mut client,
        "session.family.activity",
        session_scope(&fixture.root),
        activity(&[&direct]),
    )
    .await;
    assert_eq!((costs.code, actions.code), (5, 5));
    let root_only: v5::SessionTeamEconomicsResult = ask(
        &mut client,
        "session.team.economics",
        session_scope(&fixture.root),
        economics(&[&fixture.root]),
    )
    .await;
    assert_eq!(root_only.data.items.len(), 1);
    std::fs::rename(fixture.path.join("child-moved"), fixture.path.join("child")).unwrap();
    server.shutdown().await.unwrap();
    fixture.close().await;
}

#[compio::test]
async fn local_family_selection_accepts_128_members_without_the_remote_15_member_limit() {
    let fixture = Fixture::new().await;
    let ids = (0..128)
        .map(|index| format!("{}_member{index}", fixture.root))
        .collect::<Vec<_>>();
    for id in &ids {
        create(
            id,
            &fixture.project,
            &fixture.child_directory,
            Some(&fixture.root),
            "build",
        )
        .await;
    }
    let selected = ids.iter().map(String::as_str).collect::<Vec<_>>();
    let (server, mut client) = open(&fixture).await;
    let costs: v5::SessionTeamEconomicsResult = ask(
        &mut client,
        "session.team.economics",
        session_scope(&fixture.root),
        economics(&selected),
    )
    .await;
    assert_eq!(
        costs
            .data
            .items
            .iter()
            .map(|row| units(&row.session_id))
            .collect::<Vec<_>>(),
        ids
    );
    let actions: v5::SessionFamilyActivityResult = ask(
        &mut client,
        "session.family.activity",
        session_scope(&fixture.root),
        activity(&selected),
    )
    .await;
    assert_eq!(actions.data.items.len(), 129);
    assert_eq!(units(&actions.data.items[0].session_id), fixture.root);
    assert_eq!(
        actions.data.items[1..]
            .iter()
            .map(|row| units(&row.session_id))
            .collect::<Vec<_>>(),
        ids
    );
    server.shutdown().await.unwrap();
    fixture.close().await;
}
