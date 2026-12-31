#[path = "remove/finished.rs"]
mod finished;
mod support;

use prost::{Message, Name};
use std::time::Duration;
use support::*;
use ycoding_core::exec::timeout;
use ycoding_core::ycoding_schema::{JsonValue, LosslessString, parse_json, session};
use ycoding_core::ycoding_store::resources;
use ycoding_core::ycoding_store::session::{Document, NewEvent};
use ycoding_protocol::v5;
use ycoding_runtime::{LocalAuth, standard};

#[test]
fn removal_contract_keeps_the_existing_family_operation() {
    let dispatcher = standard().unwrap();
    assert_eq!(dispatcher.operation_id("session.remove"), Some(4054));
    assert!(dispatcher.wired().contains(&"session.remove"));
    let family = dispatcher.descriptor(4054).unwrap();
    assert_eq!(family.request_type, v5::SessionRemoveRequest::full_name());
    assert_eq!(family.result_type, v5::SessionRemoveResult::full_name());
    assert_eq!(
        family.roles,
        [
            v5::PeerRole::LocalClient as i32,
            v5::PeerRole::RemoteClient as i32,
            v5::PeerRole::Relay as i32,
        ]
    );
}

#[test]
fn removal_contract_requires_a_separate_local_finished_agent_operation() {
    const NAME: &str = "session.subagent.removeFinished";
    let dispatcher = standard().unwrap();
    let id = dispatcher
        .operation_id(NAME)
        .expect("session.subagent.removeFinished needs its own guarded operation");
    assert_eq!(id, 4135);
    assert!(dispatcher.wired().contains(&NAME));
    assert!(
        ycoding_runtime::connector::mcp::tools()
            .iter()
            .all(|tool| tool.operation != Some(NAME))
    );
    let guarded = dispatcher.descriptor(id).unwrap();
    let family = operation("session.remove");
    assert_ne!(id, family.operation_id);
    assert_ne!(guarded.request_type, family.request_type);
    assert_ne!(guarded.result_type, family.result_type);
    assert_eq!(guarded.roles, [v5::PeerRole::LocalClient as i32]);
    assert_eq!(guarded.scope, family.scope);
    assert_eq!(guarded.mutation, family.mutation);
    assert_eq!(guarded.settlement, family.settlement);
    assert_eq!(guarded.paging, family.paging);
    assert_eq!(guarded.streaming, family.streaming);
    assert_eq!(guarded.sensitivity, family.sensitivity);
}

fn remove_request(session: &str) -> Vec<u8> {
    v5::SessionRemoveRequest {
        params: v5::SessionRemoveRequestParams {
            command_id: None,
            session_id: text(session),
        },
    }
    .encode_to_vec()
}

#[compio::test]
async fn removing_a_stable_family_does_not_rescan_it_per_child() {
    let world = world();
    const CHILDREN: usize = 32;
    world
        .store
        .submit(|tx| {
            use ycoding_core::ycoding_store::session::SessionTable;
            SessionTable::insert(tx, &record("ses_wide"))?;
            for i in 0..CHILDREN {
                let mut row = record(&format!("ses_wide_{i}"));
                row.parent_id = Some("ses_wide".into());
                SessionTable::insert(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let statement = world.store.read_statement(usize::MAX);
    let mut settings = services(LocalAuth::disabled(), true);
    let core = settings.core.as_mut().unwrap();
    core.locations = ycoding_runtime::Locations::new(
        statement.client().clone(),
        core.sessions.clone(),
        configuration(),
        core.events.clone(),
        core.autonomy.clone(),
        core.reviews.clone(),
    );
    let server = start(settings, standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let _: v5::SessionRemoveResult = success(
        client
            .call(
                "session.remove",
                session_scope("ses_wide"),
                remove_request("ses_wide"),
            )
            .await,
    );
    server.shutdown().await.unwrap();
    for i in 0..CHILDREN {
        let id = session::Id::new(format!("ses_wide_{i}")).unwrap();
        assert!(world.core.sessions.get(&id).unwrap().is_none());
    }
    let reads = statement.usage().rows;
    assert!(
        reads <= 3 * (CHILDREN + 1),
        "read {reads} rows for {CHILDREN} children"
    );
}

#[compio::test]
async fn session_remove_deletes_the_family_and_reports_unknown_sessions() {
    timeout(Duration::from_secs(60), async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let sessions = &world().core.sessions;
        sessions
            .create(NewEvent {
                id: "evt_create_doomed_kid".into(),
                aggregate_id: "ses_doomed_kid".into(),
                created: 5,
                type_: "session.created.2".into(),
                data: parse_json(
                    r#"{"sessionID":"ses_doomed_kid","projectID":"prj_one","location":{"directory":"/project"},"title":"Kid","created":5,"parentID":"ses_doomed"}"#,
                )
                .unwrap(),
            })
            .await
            .unwrap();
        let id = |value: &str| session::Id::new(value).unwrap();

        let removed: v5::SessionRemoveResult = success(
            client
                .call(
                    "session.remove",
                    session_scope("ses_doomed"),
                    remove_request("ses_doomed"),
                )
                .await,
        );
        assert_eq!(removed.data, v5::Empty {});
        assert!(sessions.get(&id("ses_doomed")).unwrap().is_none());
        assert!(sessions.get(&id("ses_doomed_kid")).unwrap().is_none());
        assert!(sessions.get(&id("ses_doomed_two")).unwrap().is_some());

        let again: v5::SessionRemoveResult = success(
            client
                .call(
                    "session.remove",
                    session_scope("ses_doomed"),
                    remove_request("ses_doomed"),
                )
                .await,
        );
        assert_eq!(again.data, v5::Empty {});

        let unknown = rejected(
            client
                .call(
                    "session.remove",
                    session_scope("ses_never_existed"),
                    remove_request("ses_never_existed"),
                )
                .await,
        );
        assert_eq!(unknown.type_name, v5::SessionNotFoundError::full_name());
        assert!(
            operation("session.remove")
                .error_types
                .contains(&unknown.type_name)
        );
        server.shutdown().await.unwrap();
    })
    .await
    .expect("test exceeded its time bound");
}

#[compio::test]
async fn session_remove_succeeds_beside_more_unrelated_settings_than_one_transaction_reads() {
    timeout(Duration::from_secs(120), async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let world = world();
        world
            .core
            .sessions
            .create(NewEvent {
                id: "evt_create_bulky".into(),
                aggregate_id: "ses_bulky".into(),
                created: 5,
                type_: "session.created.2".into(),
                data: parse_json(
                    r#"{"sessionID":"ses_bulky","projectID":"prj_one","location":{"directory":"/project"},"title":"Bulky","created":5}"#,
                )
                .unwrap(),
            })
            .await
            .unwrap();
        let removed_marker: LosslessString = r#"skill-automatic:"ses_bulky":cue:test"#.into();
        let kept_marker: LosslessString = r#"skill-automatic:"ses_bulky_two":cue:test"#.into();
        let unrelated = |n: usize| LosslessString::from(format!("unrelated:{n:05}"));
        for start in (0..70_000).step_by(10_000) {
            let (removed_marker, kept_marker) = (removed_marker.clone(), kept_marker.clone());
            world
                .store
                .submit(move |tx| {
                    let value = Document::new(JsonValue::Bool(true))?;
                    for key in (start..start + 10_000)
                        .map(unrelated)
                        .chain([removed_marker, kept_marker])
                    {
                        resources::set_kv(tx, &key, &value, 1)?;
                    }
                    Ok(())
                })
                .unwrap()
                .await
                .unwrap();
        }

        let removed: v5::SessionRemoveResult = success(
            client
                .call(
                    "session.remove",
                    session_scope("ses_bulky"),
                    remove_request("ses_bulky"),
                )
                .await,
        );

        assert_eq!(removed.data, v5::Empty {});
        let id = session::Id::new("ses_bulky").unwrap();
        assert!(world.core.sessions.get(&id).unwrap().is_none());
        let snapshot = world.store.snapshot().unwrap();
        assert!(resources::get_kv(&snapshot, &removed_marker).unwrap().is_none());
        assert!(resources::get_kv(&snapshot, &kept_marker).unwrap().is_some());
        for n in [0, 69_999] {
            assert!(resources::get_kv(&snapshot, &unrelated(n)).unwrap().is_some());
        }
        server.shutdown().await.unwrap();
    })
    .await
    .expect("test exceeded its time bound");
}

#[compio::test]
async fn deletion_receipt_is_durable_and_scoped_to_its_command_and_session() {
    const ID: &str = "ses_retry_removal";
    insert_session(ID, "/project", None).await;
    let payload = |id: &str, command: &str| {
        v5::SessionRemoveRequest {
            params: v5::SessionRemoveRequestParams {
                command_id: Some(text(command)),
                session_id: text(id),
            },
        }
        .encode_to_vec()
    };
    for _ in 0..2 {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let _: v5::SessionRemoveResult = success(
            client
                .call("session.remove", session_scope(ID), payload(ID, "delete-1"))
                .await,
        );
        drop(client);
        server.shutdown().await.unwrap();
    }
    let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let replay: v5::SessionRemoveResult = success(
        client
            .call(
                "session.remove",
                session_scope(ID),
                payload(ID, "different"),
            )
            .await,
    );
    assert_eq!(replay.data, v5::Empty {});
    let unknown = rejected(
        client
            .call(
                "session.remove",
                session_scope("ses_retry_unknown"),
                payload("ses_retry_unknown", "unknown-session-command"),
            )
            .await,
    );
    assert_eq!(unknown.type_name, v5::SessionNotFoundError::full_name());
    insert_session("ses_retry_neighbor", "/project", None).await;
    rejected(
        client
            .call(
                "session.remove",
                session_scope("ses_retry_neighbor"),
                payload("ses_retry_neighbor", "delete-1"),
            )
            .await,
    );
    assert!(
        world()
            .core
            .sessions
            .get(&session::Id::new("ses_retry_neighbor").unwrap())
            .unwrap()
            .is_some()
    );
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn session_autonomy_set_succeeds_without_cold_location_boot() {
    timeout(Duration::from_secs(30), async {
        let settings = services(LocalAuth::disabled(), true);
        let core = settings.core.as_ref().unwrap().clone();
        let server = start(settings, standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let id = "ses_autonomy_cold";
        world()
            .core
            .sessions
            .create(NewEvent {
                id: "evt_create_autonomy_cold".into(),
                aggregate_id: id.into(),
                created: 5,
                type_: "session.created.2".into(),
                data: parse_json(&format!(
                    r#"{{"sessionID":"{id}","projectID":"prj_one","location":{{"directory":"/project/cold_autonomy"}},"title":"Cold","created":5}}"#
                ))
                .unwrap(),
            })
            .await
            .unwrap();
        assert!(
            !core
                .locations
                .cached()
                .iter()
                .any(|(dir, _)| dir.as_str() == Some("/project/cold_autonomy")),
            "precondition: location must start cold"
        );
        let result: v5::SessionAutonomySetResult = success(
            client
                .call(
                    "session.autonomy.set",
                    session_scope(id),
                    v5::SessionAutonomySetRequest {
                        params: v5::SessionAutonomySetRequestParams {
                            session_id: text(id),
                        },
                        payload: v5::SessionAutonomySet {
                            kind: Some(v5::session_autonomy_set::Kind::Value9(
                                v5::SessionAutonomySetValue9 { execution: 2 },
                            )),
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        assert_eq!(result.data.execution, Some(2));
        assert!(
            !core
                .locations
                .cached()
                .iter()
                .any(|(dir, _)| dir.as_str() == Some("/project/cold_autonomy")),
            "session.autonomy.set must not cold-boot the session Location"
        );
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn session_remove_interrupts_active_session_before_awaiting_transition() {
    timeout(Duration::from_secs(30), async {
        let id = "ses_cooking_remove";
        world()
            .core
            .sessions
            .create(NewEvent {
                id: "evt_create_cooking_remove".into(),
                aggregate_id: id.into(),
                created: 5,
                type_: "session.created.2".into(),
                data: parse_json(&format!(
                    r#"{{"sessionID":"{id}","projectID":"prj_one","location":{{"directory":"/project/team"}},"title":"Cooking","created":5}}"#
                ))
                .unwrap(),
            })
            .await
            .unwrap();
        let sid = session::Id::new(id).unwrap();
        world().core.execution.request_resume(&sid).await.unwrap();
        timeout(Duration::from_secs(5), world().active_children.started(&sid))
            .await
            .unwrap();
        assert!(
            world().core.execution.is_active(&sid),
            "precondition: session must be actively running before removal"
        );

        let guard = world()
            .core
            .execution
            .coordinator()
            .transition(&sid)
            .await
            .unwrap();
        let holder_id = sid.clone();
        let holder = ycoding_core::exec::spawn(async move {
            let _guard = guard;
            while world().core.execution.is_active(&holder_id) {
                ycoding_core::exec::sleep(Duration::from_millis(10)).await;
            }
        });

        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let removed: v5::SessionRemoveResult = success(
            timeout(
                Duration::from_secs(5),
                client.call("session.remove", session_scope(id), remove_request(id)),
            )
            .await
            .expect("session.remove must interrupt active cooking before awaiting transition"),
        );
        assert_eq!(removed.data, v5::Empty {});
        timeout(Duration::from_secs(5), holder)
            .await
            .unwrap()
            .unwrap();
        assert!(!world().core.execution.is_active(&sid));
        assert!(world().core.sessions.get(&sid).unwrap().is_none());
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[compio::test]
async fn a_conflicting_deletion_receipt_cannot_interrupt_an_unrelated_active_target() {
    timeout(Duration::from_secs(30), async {
        let one = "ses_receipt_owner";
        let two = "ses_receipt_running";
        insert_session(one, "/project", None).await;
        insert_session(two, "/project/team", None).await;
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let request = |id: &str| {
            v5::SessionRemoveRequest {
                params: v5::SessionRemoveRequestParams {
                    command_id: Some(text("remove_single_owner")),
                    session_id: text(id),
                },
            }
            .encode_to_vec()
        };
        let _: v5::SessionRemoveResult = success(
            client
                .call("session.remove", session_scope(one), request(one))
                .await,
        );
        let target = session::Id::new(two).unwrap();
        let execution = &world().core.execution;
        execution.request_resume(&target).await.unwrap();
        timeout(
            Duration::from_secs(5),
            world().active_children.started(&target),
        )
        .await
        .unwrap();
        assert!(execution.is_active(&target));
        let error = rejected(
            client
                .call("session.remove", session_scope(two), request(two))
                .await,
        );
        assert!(
            operation("session.remove")
                .error_types
                .contains(&error.type_name)
        );
        let cancelled = timeout(Duration::from_millis(300), execution.await_idle(&target))
            .await
            .is_ok();
        let kept = world().core.sessions.get(&target).unwrap().is_some();
        execution.request_interrupt(&target).unwrap();
        server.shutdown().await.unwrap();
        assert!(kept);
        assert!(
            !cancelled,
            "a command already owned by another target must not signal cancellation"
        );
    })
    .await
    .unwrap();
}
