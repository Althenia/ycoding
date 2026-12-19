mod support;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use support::{wire::*, *};
use ycoding_protocol::v5;

async fn bounded<F: std::future::Future>(future: F) -> F::Output {
    ycoding_core::exec::timeout(Duration::from_secs(120), future)
        .await
        .expect("test exceeded its time bound")
}

fn git(directory: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "user.email=test@ycoding.test",
            "-c",
            "user.name=Test",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn conversation(name: &str) -> (String, PathBuf) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("runtime-scenario-{name}-{}", std::process::id()));
    let repository = root.join("project");
    fs::create_dir_all(&repository).unwrap();
    let repository = fs::canonicalize(repository).unwrap();
    git(&repository, &["init", "-q"]);
    fs::write(repository.join("notes.txt"), "draft").unwrap();
    git(&repository, &["add", "."]);
    git(&repository, &["commit", "-q", "-m", "initial"]);
    let session = format!("ses_scenario_{name}");
    let project = format!("prj_scenario_{name}");
    let path = repository.to_str().unwrap();
    insert_project(&project, path).await;
    insert_session_of(&project, &session, path, None).await;
    for (id, kind, seq, data) in [
        (
            "first_prompt",
            "user",
            1,
            r#"{"time":{"created":1},"text":"Name a color"}"#,
        ),
        ("first_reply", "assistant", 2, &reply("Blue")),
        (
            "last_prompt",
            "user",
            3,
            r#"{"time":{"created":3},"text":"Write a haiku about rain"}"#,
        ),
        (
            "last_reply",
            "assistant",
            4,
            &reply("Soft rain on the roof"),
        ),
    ] {
        insert_message(&session, &format!("msg_{name}_{id}"), kind, seq, data).await;
    }
    (session, root)
}

fn reply(text: &str) -> String {
    format!(
        r#"{{"time":{{"created":2,"completed":3}},"agent":"build","model":{{"providerID":"local","id":"test"}},"content":[{{"type":"text","text":"{text}"}}],"finish":"stop"}}"#
    )
}

const SAVE: i32 = 1;
const FORK: i32 = 2;
const RESTORE: i32 = 3;

fn content(label: &str) -> String {
    format!(r#"{{"values":{{"aperture":4}},"selected":"iris","note":"{label}"}}"#)
}

#[allow(clippy::too_many_arguments)]
fn save(
    session: &str,
    message: &str,
    id: &str,
    action: i32,
    from: Option<&str>,
    label: &str,
    body: Option<String>,
    expected: Option<u64>,
) -> v5::SessionScenarioSaveRequest {
    v5::SessionScenarioSaveRequest {
        params: v5::SessionScenarioSaveRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionScenarioSaveRequestPayload {
            message_id: text(message),
            part: 0,
            block_id: text("lens"),
            scenario_id: text(id),
            action,
            from: from.map(text),
            label: text(label),
            revision: 1,
            content: body.as_deref().map(text),
            expected_head: expected,
        },
    }
}

fn list(session: &str, message: Option<&str>) -> v5::SessionScenarioListRequest {
    v5::SessionScenarioListRequest {
        params: v5::SessionScenarioListRequestParams {
            session_id: text(session),
        },
        query: v5::SessionScenarioListRequestQuery {
            message_id: message.map(text),
            limit: None,
        },
    }
}

async fn entries(client: &mut Client, session: &str) -> (u64, Option<String>, Vec<String>) {
    let result: v5::SessionScenarioListResult = ask(
        client,
        "session.scenario.list",
        session_scope(session),
        list(session, None),
    )
    .await;
    assert!(!result.data.truncated);
    let blocks = result.data.blocks;
    assert!(blocks.len() <= 1);
    blocks.first().map_or((0, None, Vec::new()), |block| {
        (
            block.head,
            block.current.as_ref().map(units),
            block.entries.iter().map(|entry| units(&entry.id)).collect(),
        )
    })
}

fn saved_events(client: &Client, sub: &str) -> Vec<v5::SessionLogItemValue88Data> {
    client
        .batches
        .iter()
        .filter(|batch| batch.subscription_id == sub)
        .flat_map(|batch| batch.events.iter())
        .filter(|record| record.durable.is_some())
        .map(session_log_record)
        .filter_map(|record| {
            match <v5::SessionLogItem as prost::Message>::decode(record.event.payload.as_slice())
                .unwrap()
                .kind
            {
                Some(v5::session_log_item::Kind::Value88(event)) => Some(event.data),
                _ => None,
            }
        })
        .collect()
}

fn saved(client: &Client, sub: &str) -> Vec<(String, u64)> {
    saved_events(client, sub)
        .iter()
        .map(|data| (units(&data.entry.id), data.head))
        .collect()
}

#[compio::test]
async fn explicit_save_fork_and_restore_append_entries_and_keep_history() {
    bounded(async {
        let (session, root) = conversation("flow").await;
        let reply = "msg_flow_last_reply";
        let (server, mut client) = open().await;
        let mut follower = Client::open(server.address(), &[]).await.unwrap();
        let scope = session_scope(&session);
        let request = follower
            .send(
                "session.log",
                scope.clone(),
                prost::Message::encode_to_vec(&v5::SessionLogRequest {
                    params: v5::SessionLogRequestParams {
                        session_id: text(&session),
                    },
                    query: v5::SessionLogRequestQuery {
                        after: None,
                        follow: Some(true),
                    },
                }),
            )
            .await;
        let sub = follower.subscribe_log(&request, scope.clone()).await;

        let first: v5::SessionScenarioSaveResult = ask(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_a",
                SAVE,
                None,
                "f/4",
                Some(content("a")),
                None,
            ),
        )
        .await;
        assert_eq!(first.data.head, 1);
        assert_eq!(
            first.data.current.as_ref().map(units).as_deref(),
            Some("scn_a")
        );

        let forked: v5::SessionScenarioSaveResult = ask(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_b",
                FORK,
                Some("scn_a"),
                "f/4 copy",
                Some(content("ignored")),
                Some(1),
            ),
        )
        .await;
        assert_eq!(forked.data.head, 2);
        assert_eq!(units(&forked.data.entry.content), content("a"));
        assert_eq!(
            forked.data.entry.from.as_ref().map(units).as_deref(),
            Some("scn_a")
        );

        let _: v5::SessionScenarioSaveResult = ask(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_c",
                SAVE,
                None,
                "f/8",
                Some(content("c")),
                None,
            ),
        )
        .await;
        let restored: v5::SessionScenarioSaveResult = ask(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_d",
                RESTORE,
                Some("scn_a"),
                "restored",
                None,
                Some(3),
            ),
        )
        .await;
        assert_eq!(restored.data.head, 4);
        assert_eq!(units(&restored.data.entry.content), content("a"));
        ycoding_core::exec::timeout(Duration::from_secs(20), async {
            while saved_events(&follower, &sub).len() < 4 {
                follower.step().await;
            }
        })
        .await
        .expect("the follower never received every saved event");
        let events = saved_events(&follower, &sub);
        for (event, result, id, head, current) in [
            (&events[0], &first.data, "scn_a", 1, "scn_a"),
            (&events[1], &forked.data, "scn_b", 2, "scn_b"),
        ] {
            assert_eq!(units(&event.session_id), session);
            assert_eq!(units(&event.message_id), reply);
            assert_eq!(event.part, 0);
            assert_eq!(units(&event.block_id), "lens");
            assert_eq!(event.head, head);
            assert_eq!(event.current.as_ref().map(units).as_deref(), Some(current));
            assert_eq!(units(&event.entry.id), id);
            assert_eq!(event.entry, result.entry);
            assert_eq!(event.head, result.head);
            assert!(event.entry.created > 0.0);
            assert_eq!(event.entry.revision, 1);
        }
        assert_eq!(events[0].entry.action, SAVE);
        assert_eq!(events[0].entry.from, None);
        assert_eq!(units(&events[0].entry.label), "f/4");
        assert_eq!(units(&events[0].entry.content), content("a"));
        assert_eq!(events[1].entry.action, FORK);
        assert_eq!(
            events[1].entry.from.as_ref().map(units).as_deref(),
            Some("scn_a")
        );
        assert_eq!(units(&events[1].entry.label), "f/4 copy");
        assert_eq!(units(&events[1].entry.content), content("a"));
        assert_eq!(events[2].entry.action, SAVE);
        assert_eq!(events[3].entry.action, RESTORE);
        assert_eq!(
            entries(&mut client, &session).await,
            (
                4,
                Some("scn_d".into()),
                vec![
                    "scn_a".into(),
                    "scn_b".into(),
                    "scn_c".into(),
                    "scn_d".into()
                ]
            )
        );

        server.shutdown().await.unwrap();
        let (server, mut again) = open().await;
        assert_eq!(entries(&mut again, &session).await.0, 4);
        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}

#[compio::test]
async fn a_replayed_save_appends_nothing_and_a_reused_id_with_other_content_conflicts() {
    bounded(async {
        let (session, root) = conversation("replay").await;
        let reply = "msg_replay_last_reply";
        let (server, mut client) = open().await;
        let scope = session_scope(&session);
        let request = || {
            save(
                &session,
                reply,
                "scn_a",
                SAVE,
                None,
                "f/4",
                Some(content("a")),
                None,
            )
        };

        let first: v5::SessionScenarioSaveResult = ask(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            request(),
        )
        .await;
        let again: v5::SessionScenarioSaveResult = ask(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            request(),
        )
        .await;
        assert_eq!(first.data.head, 1);
        assert_eq!(again.data.head, 1);
        assert_eq!(first.data.entry.created, again.data.entry.created);
        assert_eq!(entries(&mut client, &session).await.2, ["scn_a"]);

        let other: v5::ConflictError = refuse(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_a",
                SAVE,
                None,
                "f/4",
                Some(content("different")),
                None,
            ),
        )
        .await;
        assert!(units(&other.message).contains("different content"));
        assert_eq!(entries(&mut client, &session).await.0, 1);

        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}

#[compio::test]
async fn two_clients_see_each_save_once_and_a_stale_owner_is_refused() {
    bounded(async {
        let (session, root) = conversation("clients").await;
        let reply = "msg_clients_last_reply";
        let (server, mut web) = open().await;
        let mut desktop = Client::open(server.address(), &[]).await.unwrap();
        let scope = session_scope(&session);
        let request = desktop
            .send(
                "session.log",
                scope.clone(),
                prost::Message::encode_to_vec(&v5::SessionLogRequest {
                    params: v5::SessionLogRequestParams {
                        session_id: text(&session),
                    },
                    query: v5::SessionLogRequestQuery {
                        after: None,
                        follow: Some(true),
                    },
                }),
            )
            .await;
        let sub = desktop.subscribe_log(&request, scope.clone()).await;

        let _: v5::SessionScenarioSaveResult = ask(
            &mut web,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_w",
                SAVE,
                None,
                "from web",
                Some(content("w")),
                None,
            ),
        )
        .await;
        let _: v5::SessionScenarioSaveResult = ask(
            &mut web,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_w",
                SAVE,
                None,
                "from web",
                Some(content("w")),
                None,
            ),
        )
        .await;
        ycoding_core::exec::timeout(Duration::from_secs(20), async {
            while saved(&desktop, &sub).is_empty() {
                desktop.step().await;
            }
        })
        .await
        .expect("the desktop never received the saved event");
        desktop.run_for(Duration::from_millis(200)).await;
        assert_eq!(saved(&desktop, &sub), [("scn_w".to_string(), 1)]);

        let _: v5::SessionScenarioSaveResult = ask(
            &mut desktop,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_d",
                SAVE,
                None,
                "from desktop",
                Some(content("d")),
                None,
            ),
        )
        .await;
        let stale: v5::ConflictError = refuse(
            &mut web,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_x",
                RESTORE,
                Some("scn_w"),
                "stale",
                None,
                Some(1),
            ),
        )
        .await;
        assert!(units(&stale.message).contains("head is 2"));
        assert_eq!(entries(&mut web, &session).await.2, ["scn_w", "scn_d"]);
        let _: v5::SessionScenarioSaveResult = ask(
            &mut web,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_x",
                RESTORE,
                Some("scn_w"),
                "restored",
                None,
                Some(2),
            ),
        )
        .await;
        assert_eq!(
            entries(&mut desktop, &session).await,
            (
                3,
                Some("scn_x".into()),
                vec!["scn_w".into(), "scn_d".into(), "scn_x".into()]
            )
        );

        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}

#[compio::test]
async fn unknown_sessions_user_messages_and_limits_are_refused_without_writes() {
    bounded(async {
        let (session, root) = conversation("refuse").await;
        let reply = "msg_refuse_last_reply";
        let (server, mut client) = open().await;
        let scope = session_scope(&session);

        let prompt: v5::MessageNotFoundError = refuse(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                "msg_refuse_last_prompt",
                "scn_a",
                SAVE,
                None,
                "a",
                Some(content("a")),
                None,
            ),
        )
        .await;
        assert_eq!(units(&prompt.message_id), "msg_refuse_last_prompt");
        let missing = "ses_scenario_missing";
        let _: v5::SessionNotFoundError = refuse(
            &mut client,
            "session.scenario.save",
            session_scope(missing),
            save(
                missing,
                reply,
                "scn_a",
                SAVE,
                None,
                "a",
                Some(content("a")),
                None,
            ),
        )
        .await;
        let _: v5::InvalidRequestError = refuse(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_a",
                RESTORE,
                Some("scn_none"),
                "a",
                None,
                Some(0),
            ),
        )
        .await;
        let _: v5::InvalidRequestError = refuse(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_a",
                SAVE,
                None,
                "a",
                Some("not json".into()),
                None,
            ),
        )
        .await;
        assert_eq!(entries(&mut client, &session).await, (0, None, Vec::new()));

        for index in 0..24 {
            let _: v5::SessionScenarioSaveResult = ask(
                &mut client,
                "session.scenario.save",
                scope.clone(),
                save(
                    &session,
                    reply,
                    &format!("scn_{index}"),
                    SAVE,
                    None,
                    "n",
                    Some("{}".into()),
                    None,
                ),
            )
            .await;
        }
        let full: v5::InvalidRequestError = refuse(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_over",
                SAVE,
                None,
                "n",
                Some("{}".into()),
                None,
            ),
        )
        .await;
        assert!(units(&full.message).contains("count"));
        assert_eq!(entries(&mut client, &session).await.0, 24);

        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}

fn in_block(
    mut request: v5::SessionScenarioSaveRequest,
    block: &str,
) -> v5::SessionScenarioSaveRequest {
    request.payload.block_id = text(block);
    request
}

#[compio::test]
async fn the_257th_block_is_refused_and_every_held_block_stays_listed_and_savable() {
    bounded(async {
        let (session, root) = conversation("blocks").await;
        let reply = "msg_blocks_last_reply";
        let (server, mut client) = open().await;
        let scope = session_scope(&session);
        let first = |index: usize| {
            in_block(
                save(
                    &session,
                    reply,
                    &format!("scn_first_{index}"),
                    SAVE,
                    None,
                    "n",
                    Some("{}".into()),
                    None,
                ),
                &format!("blk_{index}"),
            )
        };

        for index in 0..256 {
            let _: v5::SessionScenarioSaveResult = ask(
                &mut client,
                "session.scenario.save",
                scope.clone(),
                first(index),
            )
            .await;
        }
        let over: v5::InvalidRequestError = refuse(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            first(256),
        )
        .await;
        assert!(units(&over.message).contains("count"));

        let held: v5::SessionScenarioSaveResult = ask(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            in_block(
                save(
                    &session,
                    reply,
                    "scn_second_0",
                    SAVE,
                    None,
                    "n",
                    Some("{}".into()),
                    None,
                ),
                "blk_0",
            ),
        )
        .await;
        assert_eq!(held.data.head, 2);
        let listed: v5::SessionScenarioListResult = ask(
            &mut client,
            "session.scenario.list",
            scope.clone(),
            list(&session, None),
        )
        .await;
        assert_eq!(listed.data.blocks.len(), 256);
        assert!(!listed.data.truncated);

        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}

#[compio::test]
async fn a_save_naming_an_unknown_source_is_refused_and_a_known_source_cannot_hide_changed_content()
{
    bounded(async {
        let (session, root) = conversation("from").await;
        let reply = "msg_from_last_reply";
        let (server, mut client) = open().await;
        let scope = session_scope(&session);
        let _: v5::SessionScenarioSaveResult = ask(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_a",
                SAVE,
                None,
                "a",
                Some(content("a")),
                None,
            ),
        )
        .await;

        let _: v5::InvalidRequestError = refuse(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_b",
                SAVE,
                Some("scn_none"),
                "b",
                Some(content("a")),
                None,
            ),
        )
        .await;
        assert_eq!(entries(&mut client, &session).await.2, ["scn_a"]);

        let _: v5::SessionScenarioSaveResult = ask(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_b",
                SAVE,
                Some("scn_a"),
                "b",
                Some(content("a")),
                None,
            ),
        )
        .await;
        let _: v5::ConflictError = refuse(
            &mut client,
            "session.scenario.save",
            scope.clone(),
            save(
                &session,
                reply,
                "scn_b",
                SAVE,
                Some("scn_a"),
                "b",
                Some(content("changed")),
                None,
            ),
        )
        .await;
        assert_eq!(entries(&mut client, &session).await.2, ["scn_a", "scn_b"]);

        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}
