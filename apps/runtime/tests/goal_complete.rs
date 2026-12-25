mod support;

use prost::Message;
use std::time::Duration;
use support::*;
use ycoding_core::exec::timeout;
use ycoding_core::job::StartInput;
use ycoding_core::session::autonomy::{Goal, GoalStatus};
use ycoding_core::ycoding_schema::{parse_json, session};
use ycoding_core::ycoding_store::session::{Message as Row, MessageTable, NewEvent};
use ycoding_protocol::v5;
use ycoding_runtime::{LocalAuth, standard};

async fn seed(name: &str, objective: &str) -> session::Id {
    let id = session::Id::new(name).unwrap();
    world()
        .core
        .sessions
        .create(NewEvent {
            id: format!("evt_create_{name}").into(),
            aggregate_id: name.into(),
            created: 5,
            type_: "session.created.2".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{name}","projectID":"prj_one","location":{{"directory":"/project/{name}"}},"title":"Goal","created":5}}"#
            ))
            .unwrap(),
        })
        .await
        .unwrap();
    world()
        .core
        .autonomy
        .set_goal(&id, Goal::new(objective, None, None))
        .await
        .unwrap();
    id
}

async fn mark(client: &mut Client, name: &str) -> ycoding_protocol::connection::Outcome {
    client
        .call(
            "session.autonomy.set",
            session_scope(name),
            v5::SessionAutonomySetRequest {
                params: v5::SessionAutonomySetRequestParams {
                    session_id: text(name),
                },
                payload: v5::SessionAutonomySet {
                    kind: Some(v5::session_autonomy_set::Kind::Value10(
                        v5::SessionAutonomySetValue10 {
                            complete_goal: true,
                            expected_revision: None,
                        },
                    )),
                },
            }
            .encode_to_vec(),
        )
        .await
}

fn status(id: &session::Id) -> GoalStatus {
    world().core.autonomy.get(id).unwrap().goal.unwrap().status
}

async fn refused(client: &mut Client, id: &session::Id, name: &str, reason: &str) {
    let payload = rejected(mark(client, name).await);
    let error = v5::InvalidRequestError::decode(payload.payload.as_slice()).unwrap();
    let message = units(&error.message);
    assert!(message.contains(reason), "{message}");
    assert_eq!(status(id), GoalStatus::Active);
}

#[compio::test]
async fn marking_a_goal_complete_is_refused_for_the_agents_reasons_and_changes_nothing() {
    timeout(Duration::from_secs(60), async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();

        let rework = seed("ses_complete_rework", "Ship it").await;
        world()
            .core
            .autonomy
            .rework(&rework, "parser".into(), "check failed".into(), true)
            .await
            .unwrap();
        refused(
            &mut client,
            &rework,
            "ses_complete_rework",
            "open rework parser is unresolved",
        )
        .await;

        let checked = seed("ses_complete_check", "Ship it and pass ./check.sh").await;
        let data = r#"{"agent":"build","model":{"providerID":"fake","id":"fake"},"time":{"created":6,"completed":6},"content":[{"type":"tool","id":"call_edit","name":"edit","time":{"created":6,"completed":6},"state":{"status":"completed","input":{},"structured":{},"content":[]}}]}"#;
        let row = Row {
            id: "msg_complete_check".into(),
            session_id: "ses_complete_check".into(),
            type_: "assistant".into(),
            seq: 6,
            time_created: 6,
            time_updated: 6,
            data: parse_json(data).unwrap(),
        };
        world()
            .store
            .submit(move |tx| MessageTable::insert(tx, &row))
            .unwrap()
            .await
            .unwrap();
        refused(
            &mut client,
            &checked,
            "ses_complete_check",
            "Required check ./check.sh is unrun",
        )
        .await;

        let reviewed = seed("ses_complete_review", "Ship it").await;
        world()
            .store
            .submit(|tx| {
                ycoding_core::ycoding_store::session::append(
                    tx,
                    &NewEvent {
                        id: "evt_review_complete".into(),
                        aggregate_id: "ses_complete_review".into(),
                        created: 7,
                        type_: "session.review.deferred.1".into(),
                        data: parse_json(r#"{"sessionID":"ses_complete_review","itemID":"rvw_complete","kind":"question","reason":"free_text","origin":{"requestID":"frm_complete"},"payload":{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}}"#)
                            .unwrap(),
                    },
                    None,
                )
                .map(|_| ())
            })
            .unwrap()
            .await
            .unwrap();
        refused(
            &mut client,
            &reviewed,
            "ses_complete_review",
            "family reviews remain open",
        )
        .await;

        let running = seed("ses_complete_running", "Ship it").await;
        let (finish, finished) = futures_channel::oneshot::channel::<()>();
        world()
            .core
            .execution
            .jobs()
            .start(StartInput {
                id: None,
                kind: "shell".into(),
                title: None,
                metadata: Some(
                    [(String::from("sessionID"), "ses_complete_running".into())]
                        .into_iter()
                        .collect(),
                ),
                run: Box::pin(async move {
                    let _ = finished.await;
                    Ok(String::new())
                }),
            })
            .unwrap();
        refused(
            &mut client,
            &running,
            "ses_complete_running",
            "background shell in this Session family is still running",
        )
        .await;
        drop(finish);

        let clear = seed("ses_complete_clear", "Ship it").await;
        for _ in 0..2 {
            let _: v5::SessionAutonomySetResult =
                success(mark(&mut client, "ses_complete_clear").await);
            assert_eq!(status(&clear), GoalStatus::Completed);
        }
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}
