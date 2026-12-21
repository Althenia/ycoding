use ycoding_schema::{LosslessString, parse_json};
use ycoding_store::{
    Error, KeyPart, Metadata, Options, Store, TableSpec,
    coordination::{self, Group, GroupTable, Member, MemberTable, WorkArchive, WorkArchiveTable},
    native::{self, DatabaseKind},
    project, session, tuple_key,
};

fn key(id: &str) -> Vec<u8> {
    tuple_key(&[KeyPart::String(&id.into())])
}
fn group(id: &str, master: &str) -> Group {
    Group {
        id: id.into(),
        name: "Synthetic".into(),
        revision: 0,
        master_session_id: master.into(),
        concurrency: None,
        delegated_decisions: None,
        time_created: 1,
        time_updated: 1,
        outcome: None,
    }
}
fn member(group: &str, id: &str, owner: Option<&str>) -> Member {
    Member {
        group_id: group.into(),
        session_id: id.into(),
        owner_session_id: owner.map(Into::into),
    }
}
fn row(id: &str) -> session::Session {
    session::Session {
        id: id.into(),
        project_id: "prj_coord".into(),
        workspace_id: None,
        parent_id: None,
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: "/synthetic".into(),
        path: None,
        title: id.into(),
        cost: 0.0,
        tokens_input: 0,
        tokens_output: 0,
        tokens_reasoning: 0,
        tokens_cache_read: 0,
        tokens_cache_write: 0,
        revert: None,
        permission: None,
        autonomy: None,
        autonomy_revision: 0,
        orchestration_revision: 0,
        agent: None,
        model: None,
        profile_binding: None,
        daybreak: None,
        time_created: 1,
        time_updated: 1,
        time_archived: None,
        time_removed: None,
        time_active: None,
        time_pinned: None,
        time_suspended: None,
        usage_pruned_through: None,
        origin: None,
        scope: "bound".into(),
    }
}
fn store() -> Store {
    let store = Store::disposable(
        Options::core(),
        native::catalog(DatabaseKind::Core),
        Metadata::new([21; 16], 1),
    )
    .unwrap();
    store
        .submit(|tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_coord".into(),
                    worktree: "/synthetic".into(),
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
            for id in [
                "ses_master",
                "ses_member",
                "ses_owner",
                "ses_other",
                "ses_retained",
            ] {
                session::SessionTable::insert(tx, &row(id))?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    store
}

#[test]
fn scalar_codec_one_preserves_nullable_fields_odd_strings_and_strict_policy() {
    let mut row = group("cgrp_codec", "ses_master");
    row.name = LosslessString::from_utf16(vec![0xd800, 0, 0xdfff]);
    row.concurrency = Some(3);
    row.delegated_decisions = Some(
        session::Document::new(
            parse_json(r#"{"categories":["question"],"actions":["read"],"expiresAt":12}"#).unwrap(),
        )
        .unwrap(),
    );
    let bytes = GroupTable::encode(&row).unwrap();
    assert_eq!(bytes[0] & !0x80, 2);
    assert_eq!(GroupTable::decode(&bytes).unwrap(), row);
    for invalid in [&bytes[..bytes.len() - 1], &[3][..]] {
        assert!(GroupTable::decode(invalid).is_err());
    }
    let mut trailing = bytes;
    trailing.push(0);
    assert!(GroupTable::decode(&trailing).is_err());
    let plain = group("cgrp_v1", "ses_master");
    let v2_plain = GroupTable::encode(&plain).unwrap();
    assert_eq!(v2_plain[0], 2);
    assert_eq!(v2_plain.last(), Some(&0));
    let mut legacy_v1 = v2_plain[..v2_plain.len() - 1].to_vec();
    legacy_v1[0] = 1;
    assert_eq!(GroupTable::decode(&legacy_v1).unwrap(), plain);
    let mut with_outcome = row.clone();
    with_outcome.outcome = Some("😀".repeat(1000).into());
    let encoded_outcome = GroupTable::encode(&with_outcome).unwrap();
    assert_eq!(encoded_outcome[0] & !0x80, 2);
    assert_eq!(GroupTable::decode(&encoded_outcome).unwrap(), with_outcome);
    for bad_outcome in [
        "".to_owned(),
        " \t\r\n".to_owned(),
        "\u{00a0}\u{3000}\u{feff}".to_owned(),
        "x".repeat(2001),
        format!("{}x", "😀".repeat(1000)),
    ] {
        let mut invalid_outcome = row.clone();
        invalid_outcome.outcome = Some(bad_outcome.into());
        assert!(GroupTable::encode(&invalid_outcome).is_err());
    }
    let member = member("cgrp_codec", "ses_member", Some("ses_owner"));
    assert_eq!(
        MemberTable::decode(&MemberTable::encode(&member).unwrap()).unwrap(),
        member
    );
    let policy = session::Document::<ycoding_schema::coordination::DelegatedDecisions>::new(
        parse_json(r#"{"categories":[],"unknown":true}"#).unwrap(),
    )
    .unwrap();
    let mut unknown = row.clone();
    unknown.delegated_decisions = Some(policy);
    assert!(GroupTable::encode(&unknown).is_err());
    for revision in [-1, 9_007_199_254_740_992] {
        let mut invalid = row.clone();
        invalid.revision = revision;
        assert!(GroupTable::encode(&invalid).is_err());
    }
    let mut invalid = row;
    invalid.concurrency = Some(0);
    assert!(GroupTable::encode(&invalid).is_err());
}

#[test]
fn indexes_enforce_unique_masters_and_members_and_roll_back_failed_batch() {
    let store = store();
    store
        .submit(|tx| {
            GroupTable::insert(tx, &group("cgrp_first", "ses_master"))?;
            GroupTable::insert(tx, &group("cgrp_second", "ses_other"))?;
            MemberTable::insert(tx, &member("cgrp_first", "ses_member", Some("ses_owner")))
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(matches!(
        store
            .submit(|tx| GroupTable::insert(tx, &group("cgrp_duplicate", "ses_master")))
            .unwrap()
            .wait(),
        Err(Error::UniqueViolation {
            index: "coordination_group_master_idx"
        })
    ));
    assert!(matches!(
        store
            .submit(|tx| {
                MemberTable::insert(tx, &member("cgrp_second", "ses_retained", None))?;
                MemberTable::insert(tx, &member("cgrp_second", "ses_member", None))
            })
            .unwrap()
            .wait(),
        Err(Error::UniqueViolation {
            index: "coordination_member_session_idx"
        })
    ));
    let snapshot = store.snapshot().unwrap();
    assert_eq!(
        snapshot
            .index::<GroupTable>("coordination_group_master_idx", &key("ses_master"), None, 2)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        snapshot
            .index::<MemberTable>("coordination_member_owner_idx", &key("ses_owner"), None, 2)
            .unwrap()
            .len(),
        1
    );
    assert!(
        snapshot
            .index::<MemberTable>(
                "coordination_member_session_idx",
                &key("ses_retained"),
                None,
                2
            )
            .unwrap()
            .is_empty()
    );
}

#[test]
fn stored_put_retains_archived_sessions_and_checks_foreign_keys() {
    let store = store();
    store
        .submit(|tx| {
            let mut archived = row("ses_member");
            archived.time_archived = Some(3);
            session::SessionTable::put(tx, &archived)?;
            let mut master = row("ses_master");
            master.time_archived = Some(3);
            session::SessionTable::put(tx, &master)?;
            GroupTable::insert(tx, &group("cgrp_archive", "ses_master"))?;
            MemberTable::insert(tx, &member("cgrp_archive", "ses_member", Some("ses_owner")))
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(
        store
            .submit(|tx| MemberTable::put(
                tx,
                &member("cgrp_archive", "ses_member", Some("ses_absent"))
            ))
            .unwrap()
            .wait()
            .is_err()
    );
    assert!(
        store
            .submit(|tx| GroupTable::put(tx, &group("cgrp_missing", "ses_absent")))
            .unwrap()
            .wait()
            .is_err()
    );
    assert_eq!(
        coordination::members(&store.snapshot().unwrap(), &"cgrp_archive".into()).unwrap(),
        vec![member("cgrp_archive", "ses_member", Some("ses_owner"))]
    );
}

#[test]
fn archived_work_is_unique_by_group_and_task_and_cascades_across_pages() {
    fn archive(group: &str, work: &str, task: Option<&str>) -> WorkArchive {
        WorkArchive {
            group_id: group.into(),
            work_id: work.into(),
            task_id: task.map(Into::into),
            value: session::Document::new(parse_json(r#"{"status":"completed"}"#).unwrap())
                .unwrap(),
        }
    }
    let store = store();
    let task_index = "coordination_work_archive_task_idx";
    let task_key = |group: &str| {
        tuple_key(&[
            KeyPart::String(&group.into()),
            KeyPart::String(&"task".into()),
        ])
    };
    store
        .submit(|tx| {
            for (id, master) in [("cgrp_a", "ses_master"), ("cgrp_ab", "ses_other")] {
                GroupTable::insert(tx, &group(id, master))?;
                WorkArchiveTable::insert(tx, &archive(id, "work", Some("task")))?;
            }
            for i in 0..129 {
                WorkArchiveTable::insert(tx, &archive("cgrp_a", &format!("work_{i}"), None))?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(
        matches!(store.submit(|tx| WorkArchiveTable::insert(tx, &archive("cgrp_a", "duplicate", Some("task")))).unwrap().wait(),
        Err(Error::UniqueViolation { index }) if index == task_index)
    );
    store
        .submit(|tx| coordination::remove_session(tx, &"ses_master".into()))
        .unwrap()
        .wait()
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    let survivor = archive("cgrp_ab", "work", Some("task"));
    assert_eq!(
        snapshot
            .scan::<WorkArchiveTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 2)
            .unwrap(),
        vec![survivor.clone()]
    );
    assert!(
        snapshot
            .index::<WorkArchiveTable>(task_index, &task_key("cgrp_a"), None, 1)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        snapshot
            .index::<WorkArchiveTable>(task_index, &task_key("cgrp_ab"), None, 1)
            .unwrap(),
        vec![survivor]
    );
    drop(snapshot);
    assert!(
        store
            .submit(|tx| coordination::delete(tx, &"cgrp_ab".into()))
            .unwrap()
            .wait()
            .unwrap()
    );
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<WorkArchiveTable>(&tuple_key(&[
                KeyPart::String(&"cgrp_ab".into()),
                KeyPart::String(&"work".into())
            ]))
            .unwrap()
            .is_none()
    );
}

#[test]
fn cleanup_matches_cascade_and_set_null_without_touching_group_version_or_events() {
    let store = store();
    store
        .submit(|tx| {
            GroupTable::insert(tx, &group("cgrp_doomed", "ses_master"))?;
            for group in ["cgrp_doomed", "cgrp_survives"] {
                ycoding_store::resources::KvTable::insert(
                    tx,
                    &ycoding_store::resources::Kv {
                        key: format!("coordination.context.{group}").into(),
                        value: session::Document::new(parse_json(r#"{"open":false}"#).unwrap())?,
                        time_created: 1,
                        time_updated: 1,
                    },
                )?;
                ycoding_store::resources::KvTable::insert(
                    tx,
                    &ycoding_store::resources::Kv {
                        key: format!("coordination.work.{group}").into(),
                        value: session::Document::new(parse_json(r#"{"open":true}"#).unwrap())?,
                        time_created: 1,
                        time_updated: 1,
                    },
                )?;
            }
            GroupTable::insert(tx, &group("cgrp_survives", "ses_other"))?;
            MemberTable::insert(tx, &member("cgrp_doomed", "ses_member", Some("ses_owner")))?;
            MemberTable::insert(
                tx,
                &member("cgrp_survives", "ses_retained", Some("ses_owner")),
            )?;
            coordination::remove_session(tx, &"ses_owner".into())?;
            assert!(
                coordination::members_in(tx, &"cgrp_survives".into())?[0]
                    .owner_session_id
                    .is_none()
            );
            coordination::remove_session(tx, &"ses_master".into())?;
            for (group, retained) in [("cgrp_doomed", false), ("cgrp_survives", true)] {
                assert_eq!(
                    tx.get::<ycoding_store::resources::KvTable>(&key(&format!(
                        "coordination.context.{group}"
                    )))?
                    .is_some(),
                    retained,
                    "only the deleted Project loses its dormant checkpoints"
                );
            }
            assert!(
                tx.get::<ycoding_store::resources::KvTable>(&key("coordination.work.cgrp_doomed"))?
                    .is_none()
            );
            assert!(
                tx.get::<ycoding_store::resources::KvTable>(&key(
                    "coordination.work.cgrp_survives"
                ))?
                .is_some()
            );
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    assert!(
        snapshot
            .get::<GroupTable>(&key("cgrp_doomed"))
            .unwrap()
            .is_none()
    );
    assert!(
        coordination::members(&snapshot, &"cgrp_doomed".into())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        snapshot.get::<GroupTable>(&key("cgrp_survives")).unwrap(),
        Some(group("cgrp_survives", "ses_other"))
    );
    assert_eq!(
        coordination::members(&snapshot, &"cgrp_survives".into()).unwrap(),
        vec![member("cgrp_survives", "ses_retained", None)]
    );
    assert!(
        snapshot
            .scan::<session::EventTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 1)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn cleanup_and_mutations_roll_back_as_one_writer_transaction() {
    let store = store();
    store
        .submit(|tx| {
            GroupTable::insert(tx, &group("cgrp_atomic", "ses_master"))?;
            MemberTable::insert(tx, &member("cgrp_atomic", "ses_member", Some("ses_owner")))
        })
        .unwrap()
        .wait()
        .unwrap();
    let failed = store
        .submit(|tx| {
            coordination::remove_session(tx, &"ses_master".into())?;
            Err::<(), _>(Error::Rejected("synthetic rollback"))
        })
        .unwrap()
        .wait();
    assert!(failed.is_err());
    let snapshot = store.snapshot().unwrap();
    assert!(
        snapshot
            .get::<GroupTable>(&key("cgrp_atomic"))
            .unwrap()
            .is_some()
    );
    assert_eq!(
        coordination::members(&snapshot, &"cgrp_atomic".into()).unwrap(),
        vec![member("cgrp_atomic", "ses_member", Some("ses_owner"))]
    );
}

#[test]
fn group_outcome_persists_across_store_reopen_without_affecting_unset_rows() {
    let dir = std::env::temp_dir().join(format!(
        "ycoding-coord-outcome-reopen-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("core.redb");
    let expected = format!("Ship #82 {}", "😀".repeat(995));
    let mut with_outcome = group("cgrp_reopen_set", "ses_master");
    with_outcome.outcome = Some(expected.clone().into());
    let unset = group("cgrp_reopen_unset", "ses_other");

    {
        let store = Store::initialize(
            &db,
            Options::core(),
            native::catalog(DatabaseKind::Core),
            Metadata::new([21; 16], 1),
        )
        .unwrap();
        let with_outcome = with_outcome.clone();
        let unset = unset.clone();
        store
            .submit(move |tx| {
                project::ProjectTable::insert(
                    tx,
                    &project::Project {
                        id: "prj_coord".into(),
                        worktree: "/synthetic".into(),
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
                for id in ["ses_master", "ses_other"] {
                    session::SessionTable::insert(tx, &row(id))?;
                }
                GroupTable::insert(tx, &with_outcome)?;
                GroupTable::insert(tx, &unset)?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        store.shutdown().unwrap();
    }

    let reopened = Store::open(&db, Options::core(), native::catalog(DatabaseKind::Core)).unwrap();
    let snapshot = reopened.snapshot().unwrap();
    assert_eq!(
        snapshot.get::<GroupTable>(&key("cgrp_reopen_set")).unwrap(),
        Some(with_outcome)
    );
    assert_eq!(
        snapshot
            .get::<GroupTable>(&key("cgrp_reopen_unset"))
            .unwrap(),
        Some(unset)
    );
    drop(snapshot);
    reopened.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
