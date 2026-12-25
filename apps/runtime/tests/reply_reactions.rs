mod support;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use support::{wire::*, *};
use ycoding_protocol::{connection::Outcome, v5};

const UP: i32 = 1;
const DOWN: i32 = 2;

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
        .join(format!("runtime-reply-{name}-{}", std::process::id()));
    let repository = root.join("project");
    fs::create_dir_all(&repository).unwrap();
    let repository = fs::canonicalize(repository).unwrap();
    git(&repository, &["init", "-q"]);
    fs::write(repository.join("notes.txt"), "draft").unwrap();
    git(&repository, &["add", "."]);
    git(&repository, &["commit", "-q", "-m", "initial"]);
    let session = format!("ses_reply_{name}");
    let project = format!("prj_reply_{name}");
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

fn rate(session: &str, message: &str, rating: Option<i32>) -> v5::SessionMessageRateRequest {
    v5::SessionMessageRateRequest {
        params: v5::SessionMessageRateRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionMessageRateRequestPayload {
            message_id: text(message),
            rating,
        },
    }
}

fn regenerate(session: &str, message: &str) -> v5::SessionRegenerateRequest {
    v5::SessionRegenerateRequest {
        params: v5::SessionRegenerateRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionRegenerateRequestPayload {
            message_id: text(message),
        },
    }
}

fn read(session: &str, message: &str) -> v5::SessionMessageRequest {
    v5::SessionMessageRequest {
        params: v5::SessionMessageRequestParams {
            session_id: text(session),
            message_id: text(message),
        },
        query: None,
    }
}

async fn rating(client: &mut Client, session: &str, message: &str) -> Option<i32> {
    let result: v5::SessionMessageResult = ask(
        client,
        "session.message",
        session_scope(session),
        read(session, message),
    )
    .await;
    let Some(v5::session_message_info::Kind::Value8(reply)) = result.data.kind else {
        panic!("{message} is not an assistant reply");
    };
    reply.rating
}

async fn admitted_text(client: &mut Client, session: &str, id: &str) -> String {
    for _ in 0..200 {
        let pending: v5::SessionPendingListResult = ask(
            client,
            "session.pending.list",
            session_scope(session),
            v5::SessionPendingListRequest {
                include_edit_revision: None,
                params: v5::SessionPendingListRequestParams {
                    session_id: text(session),
                },
            },
        )
        .await;
        if let Some(text) = pending.data.items.iter().find_map(|item| match &item.kind {
            Some(v5::session_pending_info::Kind::Value1(user)) if units(&user.id) == id => {
                Some(units(&user.data.text))
            }
            _ => None,
        }) {
            return text;
        }
        let bytes = match client
            .call(
                "session.message",
                session_scope(session),
                prost::Message::encode_to_vec(&read(session, id)),
            )
            .await
        {
            Outcome::Success { payload, .. } => Some(payload.payload),
            Outcome::BulkSuccess { bytes, .. } => Some(bytes.to_vec()),
            _ => None,
        };
        if let Some(bytes) = bytes {
            let result =
                <v5::SessionMessageResult as prost::Message>::decode(bytes.as_slice()).unwrap();
            if let Some(v5::session_message_info::Kind::Value3(user)) = result.data.kind {
                return units(&user.text);
            }
        }
        client.run_for(Duration::from_millis(25)).await;
    }
    panic!("the regenerated prompt {id} was never admitted");
}

#[compio::test]
async fn a_rating_is_stored_on_the_reply_and_survives_reconnect_and_restart() {
    bounded(async {
        let (session, root) = conversation("rate").await;
        let reply = "msg_rate_last_reply";
        let (server, mut first) = open().await;
        let scope = session_scope(&session);

        let _: v5::SessionMessageRateResult = ask(
            &mut first,
            "session.message.rate",
            scope.clone(),
            rate(&session, reply, Some(UP)),
        )
        .await;
        let mut second = Client::open(server.address(), &[]).await.unwrap();
        assert_eq!(rating(&mut second, &session, reply).await, Some(UP));
        assert_eq!(
            rating(&mut second, &session, "msg_rate_first_reply").await,
            None
        );

        let _: v5::SessionMessageRateResult = ask(
            &mut second,
            "session.message.rate",
            scope.clone(),
            rate(&session, reply, Some(DOWN)),
        )
        .await;
        assert_eq!(rating(&mut first, &session, reply).await, Some(DOWN));
        server.shutdown().await.unwrap();
        let (server, mut first) = open().await;
        let mut second = Client::open(server.address(), &[]).await.unwrap();
        assert_eq!(rating(&mut second, &session, reply).await, Some(DOWN));

        let _: v5::SessionMessageRateResult = ask(
            &mut first,
            "session.message.rate",
            scope.clone(),
            rate(&session, reply, None),
        )
        .await;
        assert_eq!(rating(&mut second, &session, reply).await, None);

        let prompt: v5::MessageNotFoundError = refuse(
            &mut first,
            "session.message.rate",
            scope.clone(),
            rate(&session, "msg_rate_last_prompt", Some(UP)),
        )
        .await;
        assert_eq!(units(&prompt.message_id), "msg_rate_last_prompt");

        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}

fn rated(client: &Client, sub: &str) -> Vec<(String, Option<i32>)> {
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
                Some(v5::session_log_item::Kind::Value87(event)) => {
                    Some((units(&event.data.message_id), event.data.rating))
                }
                _ => None,
            }
        })
        .collect()
}

#[compio::test]
async fn another_client_follows_rating_changes_as_durable_events() {
    bounded(async {
        let (session, root) = conversation("event").await;
        let reply = "msg_event_last_reply";
        let (server, mut rater) = open().await;
        let mut watcher = Client::open(server.address(), &[]).await.unwrap();
        let scope = session_scope(&session);
        let request = watcher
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
        let sub = watcher.subscribe_log(&request, scope.clone()).await;
        for value in [Some(UP), Some(UP), None] {
            let _: v5::SessionMessageRateResult = ask(
                &mut rater,
                "session.message.rate",
                scope.clone(),
                rate(&session, reply, value),
            )
            .await;
        }
        ycoding_core::exec::timeout(Duration::from_secs(20), async {
            while rated(&watcher, &sub).len() < 2 {
                watcher.step().await;
            }
        })
        .await
        .expect("the watcher never received both rating changes");
        assert_eq!(
            rated(&watcher, &sub),
            [(reply.to_string(), Some(UP)), (reply.to_string(), None)]
        );
        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}

#[compio::test]
async fn regenerate_reruns_the_latest_reply_from_its_prompt() {
    bounded(async {
        let (session, root) = conversation("rerun").await;
        let (server, mut client) = open().await;
        let scope = session_scope(&session);

        let earlier: v5::ConflictError = refuse(
            &mut client,
            "session.regenerate",
            scope.clone(),
            regenerate(&session, "msg_rerun_first_reply"),
        )
        .await;
        assert!(units(&earlier.message).contains("latest"));
        let prompt: v5::MessageNotFoundError = refuse(
            &mut client,
            "session.regenerate",
            scope.clone(),
            regenerate(&session, "msg_rerun_last_prompt"),
        )
        .await;
        assert_eq!(units(&prompt.message_id), "msg_rerun_last_prompt");

        let receipt: v5::SessionRegenerateResult = ask(
            &mut client,
            "session.regenerate",
            scope.clone(),
            regenerate(&session, "msg_rerun_last_reply"),
        )
        .await;
        let input = units(&receipt.data.id);
        assert_ne!(input, "msg_rerun_last_prompt");
        assert_eq!(units(&receipt.data.session_id), session);
        assert_eq!(
            admitted_text(&mut client, &session, &input).await,
            "Write a haiku about rain"
        );
        for removed in ["msg_rerun_last_prompt", "msg_rerun_last_reply"] {
            let gone: v5::MessageNotFoundError = refuse(
                &mut client,
                "session.message",
                scope.clone(),
                read(&session, removed),
            )
            .await;
            assert_eq!(units(&gone.message_id), removed);
        }
        assert_eq!(
            rating(&mut client, &session, "msg_rerun_first_reply").await,
            None
        );

        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}
