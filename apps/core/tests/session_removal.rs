use ycoding_core::session::{removal::Removal, store::Service};
use ycoding_schema::{parse_json, session};
use ycoding_store::session::NewEvent;

#[path = "autonomy_support/mod.rs"]
mod support;

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

async fn child(sessions: &Service, id: &str, parent: &str) {
    sessions
        .create(NewEvent {
            id: format!("evt_create_{id}").as_str().into(),
            aggregate_id: id.into(),
            created: 5,
            type_: "session.created.2".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{id}","projectID":"prj_one","location":{{"directory":"/project"}},"title":"Kid","created":5,"parentID":"{parent}"}}"#
            ))
            .unwrap(),
        })
        .await
        .unwrap();
}

#[compio::test]
async fn remove_deletes_the_session_with_every_descendant_and_nothing_else() {
    let store = support::store();
    let sessions = Service::new(store.client());
    child(&sessions, "ses_kid", "ses_one").await;
    child(&sessions, "ses_grandkid", "ses_kid").await;
    child(&sessions, "ses_other_kid", "ses_two").await;

    let removed = sessions.remove(&id("ses_one")).await.unwrap();

    assert_eq!(
        removed,
        vec![id("ses_grandkid"), id("ses_kid"), id("ses_one")]
    );
    for gone in ["ses_one", "ses_kid", "ses_grandkid"] {
        assert!(sessions.get(&id(gone)).unwrap().is_none(), "{gone}");
    }
    for kept in ["ses_two", "ses_other_kid"] {
        assert!(sessions.get(&id(kept)).unwrap().is_some(), "{kept}");
    }
}

#[compio::test]
async fn remove_of_an_unknown_session_changes_nothing() {
    let store = support::store();
    let sessions = Service::new(store.client());

    assert!(
        sessions
            .remove(&id("ses_missing"))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(sessions.get(&id("ses_one")).unwrap().is_some());
    assert!(sessions.get(&id("ses_two")).unwrap().is_some());
}

#[compio::test]
async fn remove_of_a_leaf_keeps_its_parent() {
    let store = support::store();
    let sessions = Service::new(store.client());
    child(&sessions, "ses_leaf", "ses_one").await;

    assert_eq!(
        sessions.remove(&id("ses_leaf")).await.unwrap(),
        vec![id("ses_leaf")]
    );
    assert!(sessions.get(&id("ses_leaf")).unwrap().is_none());
    assert!(sessions.get(&id("ses_one")).unwrap().is_some());
}

fn usage(id: &str, event: &str) -> NewEvent {
    NewEvent {
        id: event.into(),
        aggregate_id: id.into(),
        created: 9,
        type_: "session.usage.recorded.1".into(),
        data: parse_json(&format!(
            r#"{{"sessionID":"{id}","source":"title","cost":0,"tokens":{{"input":0,"output":0,"reasoning":0,"cache":{{"read":0,"write":0}}}}}}"#
        ))
        .unwrap(),
    }
}

fn is_tombstoned(error: &ycoding_store::Error) -> bool {
    format!("{error:?}").contains("aggregate_deleted")
}

#[compio::test]
async fn late_usage_after_removal_is_rejected_and_leaves_no_session() {
    let store = support::store();
    let sessions = Service::new(store.client());
    sessions.remove(&id("ses_one")).await.unwrap();

    let late = sessions
        .publish(usage("ses_one", "evt_late_usage"))
        .await
        .unwrap_err();

    assert!(is_tombstoned(&late), "{late:?}");
    assert!(sessions.get(&id("ses_one")).unwrap().is_none());
    sessions
        .publish(usage("ses_two", "evt_live_usage"))
        .await
        .unwrap();
}

#[compio::test]
async fn late_create_after_removal_does_not_resurrect_the_session() {
    let store = support::store();
    let sessions = Service::new(store.client());
    sessions.remove(&id("ses_one")).await.unwrap();

    let late = sessions
        .create(NewEvent {
            id: "evt_late_create".into(),
            aggregate_id: "ses_one".into(),
            created: 9,
            type_: "session.created.2".into(),
            data: parse_json(
                r#"{"sessionID":"ses_one","projectID":"prj_one","location":{"directory":"/project"},"title":"Back","created":9}"#,
            )
            .unwrap(),
        })
        .await
        .unwrap_err();

    assert!(is_tombstoned(&late), "{late:?}");
    assert!(sessions.get(&id("ses_one")).unwrap().is_none());
}

#[compio::test]
async fn repeated_removal_of_a_deleted_session_succeeds_and_an_unknown_id_stays_missing() {
    let store = support::store();
    let sessions = Service::new(store.client());
    let command = "cmd_remove_one".into();

    let first = sessions
        .remove_covered(&id("ses_one"), Some(&command), None)
        .await
        .unwrap();
    let retry = sessions
        .remove_covered(&id("ses_one"), Some(&command), None)
        .await
        .unwrap();
    let plain = sessions
        .remove_covered(&id("ses_one"), None, None)
        .await
        .unwrap();
    let unknown = sessions
        .remove_covered(&id("ses_never_existed"), None, None)
        .await
        .unwrap();

    assert!(matches!(first, Removal::Committed(ids) if ids == vec![id("ses_one")]));
    assert!(matches!(retry, Removal::Replayed));
    assert!(matches!(plain, Removal::Replayed));
    assert!(matches!(unknown, Removal::Missing));
}

#[compio::test]
async fn removing_a_session_whose_directory_is_gone_succeeds_without_recreating_it() {
    let store = support::store();
    let sessions = Service::new(store.client());
    let gone = std::env::temp_dir().join(format!("ycoding_removal_gone_{}", std::process::id()));
    assert!(!gone.exists());
    sessions
        .create(NewEvent {
            id: "evt_create_lost".into(),
            aggregate_id: "ses_lost".into(),
            created: 5,
            type_: "session.created.2".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"ses_lost","projectID":"prj_one","location":{{"directory":{}}},"title":"Lost","created":5,"parentID":"ses_one"}}"#,
                ycoding_schema::stringify_json(&ycoding_schema::JsonValue::String(
                    gone.to_string_lossy().as_ref().into()
                ))
            ))
            .unwrap(),
        })
        .await
        .unwrap();

    assert_eq!(
        sessions.remove(&id("ses_lost")).await.unwrap(),
        vec![id("ses_lost")]
    );
    assert!(sessions.get(&id("ses_lost")).unwrap().is_none());
    assert!(!gone.exists());
}

#[compio::test]
async fn a_stale_offline_client_retrying_with_its_covered_family_settles_as_already_removed() {
    let store = support::store();
    let sessions = Service::new(store.client());
    child(&sessions, "ses_kid", "ses_one").await;
    let covered: std::collections::BTreeSet<_> = ["ses_kid", "ses_one"]
        .into_iter()
        .map(|member| member.into())
        .collect();
    sessions.remove(&id("ses_one")).await.unwrap();

    let retry = sessions
        .remove_covered(&id("ses_one"), Some(&"cmd_offline".into()), Some(covered))
        .await
        .unwrap();

    assert!(matches!(retry, Removal::Replayed));
}

#[compio::test]
async fn late_events_for_a_removed_child_are_rejected_and_siblings_keep_accepting() {
    let store = support::store();
    let sessions = Service::new(store.client());
    child(&sessions, "ses_kid", "ses_one").await;
    sessions.remove(&id("ses_one")).await.unwrap();

    let late = sessions
        .publish(usage("ses_kid", "evt_late_kid_usage"))
        .await
        .unwrap_err();

    assert!(is_tombstoned(&late), "{late:?}");
    assert!(sessions.get(&id("ses_kid")).unwrap().is_none());
    sessions
        .publish(usage("ses_two", "evt_sibling_usage"))
        .await
        .unwrap();
}

#[compio::test]
async fn a_late_sync_replay_after_removal_cannot_recreate_the_session() {
    let store = support::store();
    let sessions = Service::new(store.client());
    sessions.remove(&id("ses_one")).await.unwrap();
    let next = ycoding_store::session::latest_sequence(
        &store.client().snapshot().unwrap(),
        &"ses_one".into(),
    )
    .unwrap()
        + 1;
    let late = usage("ses_one", "evt_late_sync");

    let outcome = store
        .client()
        .submit(move |tx| {
            ycoding_store::session::append(
                tx,
                &late,
                Some(&ycoding_store::session::Replay {
                    seq: next,
                    owner_id: None,
                    strict_owner: false,
                }),
            )
        })
        .unwrap()
        .await
        .unwrap_err();

    assert!(is_tombstoned(&outcome), "{outcome:?}");
    assert!(sessions.get(&id("ses_one")).unwrap().is_none());
}

#[compio::test]
async fn a_retention_purge_that_drops_the_event_history_still_rejects_late_events() {
    let store = support::store();
    let sessions = Service::new(store.client());
    sessions.remove(&id("ses_one")).await.unwrap();
    store
        .client()
        .submit(|tx| ycoding_store::session::delete_aggregate(tx, &"ses_one".into()))
        .unwrap()
        .await
        .unwrap();

    let late = sessions
        .publish(usage("ses_one", "evt_after_purge"))
        .await
        .unwrap_err();

    assert!(is_tombstoned(&late), "{late:?}");
    assert!(sessions.get(&id("ses_one")).unwrap().is_none());
}

#[compio::test]
async fn a_message_of_a_removed_session_is_refused_while_its_row_still_waits_to_be_purged() {
    use ycoding_schema::session_message;
    use ycoding_store::session::{Message, MessageTable};
    let store = support::store();
    let sessions = Service::new(store.client());
    let last = session_message::Id::new("msg_purge_11").unwrap();
    for seq in 1..=11 {
        store
            .submit(move |tx| {
                MessageTable::insert(
                    tx,
                    &Message {
                        id: format!("msg_purge_{seq}").as_str().into(),
                        session_id: "ses_one".into(),
                        type_: "user".into(),
                        seq: 1_000 + seq,
                        time_created: seq,
                        time_updated: seq,
                        data: parse_json(&format!(
                            r#"{{"text":"{}","time":{{"created":{seq}}}}}"#,
                            "x".repeat(1024 * 1024)
                        ))
                        .unwrap(),
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
    }
    assert!(sessions.get(&id("ses_one")).unwrap().is_some());
    assert!(
        sessions
            .read_message(&id("ses_one"), &last, |row, _| row.into_info())
            .unwrap()
            .is_some()
    );

    sessions.remove(&id("ses_one")).await.unwrap();

    assert!(sessions.message(&last).unwrap().is_some());
    assert!(matches!(
        sessions.read_message(&id("ses_one"), &last, |row, _| row.into_info()),
        Err(ycoding_store::Error::Domain {
            kind: "not_found",
            ..
        })
    ));
    assert!(matches!(
        sessions.read_message(&id("ses_two"), &last, |row, _| row.into_info()),
        Ok(None)
    ));
}

#[compio::test]
async fn a_growing_family_cannot_partially_commit_or_consume_the_command() {
    let store = support::store();
    let sessions = Service::new(store.client());
    child(&sessions, "ses_member", "ses_one").await;
    let first = ["ses_one", "ses_member"]
        .map(Into::into)
        .into_iter()
        .collect();
    child(&sessions, "ses_added", "ses_member").await;
    let command = "remove_growing".into();
    let root = id("ses_one");
    assert!(matches!(
        sessions
            .remove_covered(&root, Some(&command), Some(first))
            .await
            .unwrap(),
        Removal::Changed
    ));
    for member in ["ses_one", "ses_member", "ses_added", "ses_two"] {
        assert!(sessions.get(&id(member)).unwrap().is_some());
    }
    let all = ["ses_one", "ses_member", "ses_added"]
        .map(Into::into)
        .into_iter()
        .collect();
    let Removal::Committed(removed) = sessions
        .remove_covered(&root, Some(&command), Some(all))
        .await
        .unwrap()
    else {
        panic!("expected a committed family")
    };
    assert_eq!(removed, [id("ses_added"), id("ses_member"), root.clone()]);
    assert!(matches!(
        sessions
            .remove_covered(&root, Some(&command), None)
            .await
            .unwrap(),
        Removal::Replayed
    ));
    assert!(
        sessions
            .remove_covered(&id("ses_two"), Some(&command), None)
            .await
            .is_err()
    );
    assert!(sessions.get(&id("ses_two")).unwrap().is_some());
}
