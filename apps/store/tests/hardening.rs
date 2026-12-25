use std::ops::Bound;
use ycoding_schema::{LosslessString, domain, parse_json};
use ycoding_store::{
    Catalog, Error, KeyPart, Metadata, Options, Store, TableDeclaration, analytics, project,
    resources, session, tuple_key,
};

fn core_catalog() -> Catalog {
    Catalog::new(
        1,
        Box::leak(
            project::TABLES
                .iter()
                .chain(session::TABLES)
                .chain(ycoding_store::coordination::TABLES)
                .chain(resources::TABLES)
                .chain(ycoding_store::database_format::TABLES)
                .chain(&[
                    TableDeclaration::of::<analytics::DeliveryTable>(),
                    TableDeclaration::of::<analytics::IntentTable>(),
                ])
                .copied()
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
    )
}

fn new_store() -> Store {
    let store =
        Store::disposable(Options::core(), core_catalog(), Metadata::new([4; 16], 1)).unwrap();
    store
        .submit(|tx| {
            project::ProjectTable::put(
                tx,
                &project::Project {
                    id: "p".into(),
                    worktree: "".into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 0,
                    time_updated: 0,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    store
}

fn make_session(id: LosslessString) -> session::Session {
    session::Session {
        id,
        project_id: "p".into(),
        workspace_id: None,
        parent_id: None,
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: "".into(),
        path: None,
        title: "".into(),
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
        time_created: 0,
        time_updated: 0,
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

fn digest_hex(ch: char) -> LosslessString {
    std::iter::repeat_n(ch, 64).collect::<String>().into()
}

fn json_doc(text: &str) -> session::Document<domain::Json> {
    session::Document::new(parse_json(text).unwrap()).unwrap()
}

#[test]
fn manifest_references_counts_via_secondary_indexes_accurately() {
    let store = new_store();
    let target = digest_hex('a');
    let other = digest_hex('b');
    let target_clone = target.clone();
    let other_clone = other.clone();

    store
        .submit(move |tx| {
            session::SessionTable::put(tx, &make_session("s1".into()))?;
            session::SessionTable::put(tx, &make_session("s2".into()))?;
            for digest in [&target_clone, &other_clone] {
                session::ManifestTable::put(
                    tx,
                    &session::Manifest {
                        digest: digest.clone(),
                        schema_version: 1,
                        content: json_doc("{}"),
                        input_tokens: 10,
                        retained_tokens: 5,
                        time_created: 1,
                    },
                )?;
            }
            session::RevisionTable::put(
                tx,
                &session::Revision {
                    session_id: "s1".into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: Some(target_clone.clone()),
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 1,
                },
            )?;
            session::RevisionTable::put(
                tx,
                &session::Revision {
                    session_id: "s2".into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: Some(other_clone.clone()),
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 1,
                },
            )?;
            session::ContextStateTable::put(
                tx,
                &session::ContextState {
                    session_id: "s1".into(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: Some(target_clone.clone()),
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )?;
            for (idx, digest) in [
                ('1', &target_clone),
                ('2', &target_clone),
                ('3', &other_clone),
            ] {
                session::ExclusionTable::put(
                    tx,
                    &session::Exclusion {
                        session_id: "s1".into(),
                        context_revision: 0,
                        target_key: digest_hex(idx),
                        target_kind: "message".into(),
                        target_selector: json_doc("{}"),
                        dependency_group: None,
                        reason: "exact_duplicate".into(),
                        manifest_digest: digest.clone(),
                    },
                )?;
            }
            for (id, digest) in [
                ("cmp_target_1", Some(target_clone.clone())),
                ("cmp_target_2", Some(target_clone.clone())),
                ("cmp_other", Some(other_clone.clone())),
            ] {
                session::JobTable::put(
                    tx,
                    &session::Job {
                        id: id.into(),
                        session_id: "s1".into(),
                        legacy_input_id: None,
                        trigger: "manual".into(),
                        requested_through_message_id: "msg_1".into(),
                        requested_through_seq: 1,
                        base_context_revision: 0,
                        target_max_input_tokens: Some(100),
                        config_digest: Some(digest_hex('c')),
                        status: "ended".into(),
                        lease_owner: None,
                        lease_expires_at: None,
                        attempts: 1,
                        manifest_digest: digest,
                        error_code: None,
                        error_message: None,
                        time_created: 1,
                        time_started: Some(1),
                        time_ended: Some(2),
                        usage_anchor: None,
                    },
                )?;
            }
            session::JobTable::put(
                tx,
                &session::Job {
                    id: "cmp_pending".into(),
                    session_id: "s1".into(),
                    legacy_input_id: None,
                    trigger: "manual".into(),
                    requested_through_message_id: "msg_2".into(),
                    requested_through_seq: 2,
                    base_context_revision: 0,
                    target_max_input_tokens: Some(100),
                    config_digest: Some(digest_hex('c')),
                    status: "pending".into(),
                    lease_owner: None,
                    lease_expires_at: None,
                    attempts: 0,
                    manifest_digest: None,
                    error_code: None,
                    error_message: None,
                    time_created: 1,
                    time_started: None,
                    time_ended: None,
                    usage_anchor: None,
                },
            )?;
            assert_eq!(session::manifest_references(tx, &target_clone)?, 6);
            assert_eq!(session::manifest_references(tx, &other_clone)?, 3);
            assert_eq!(session::manifest_references(tx, &digest_hex('f'))?, 0);
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[test]
fn deleting_session_removes_claude_binding_kv_entry() {
    let store = new_store();
    let utf8_id: LosslessString = "ses_binding_1".into();
    let other_id: LosslessString = "ses_binding_keep".into();

    let u = utf8_id.clone();
    let o = other_id.clone();
    store
        .submit(move |tx| {
            for id in [&u, &o] {
                session::SessionTable::put(tx, &make_session(id.clone()))?;
                resources::set_kv(
                    tx,
                    &resources::claude_binding_key(id),
                    &json_doc("{\"c\":1}"),
                    1,
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();

    let u = utf8_id.clone();
    store
        .submit(move |tx| {
            assert!(session::delete(tx, &u)?);
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();

    let snapshot = store.snapshot().unwrap();
    assert!(
        resources::get_kv(&snapshot, &resources::claude_binding_key(&utf8_id))
            .unwrap()
            .is_none()
    );
    assert!(
        resources::get_kv(&snapshot, &resources::claude_binding_key(&other_id))
            .unwrap()
            .is_some()
    );
}

fn put_summary(tx: &mut ycoding_store::Write<'_>, digest: &LosslessString) -> Result<(), Error> {
    session::hold_manifest(tx, digest)?;
    session::ManifestTable::put(
        tx,
        &session::Manifest {
            digest: digest.clone(),
            schema_version: 1,
            content: json_doc("{}"),
            input_tokens: 10,
            retained_tokens: 5,
            time_created: 1,
        },
    )
}

fn put_revision(
    tx: &mut ycoding_store::Write<'_>,
    owner: &str,
    revision: i64,
    digest: Option<LosslessString>,
) -> Result<(), Error> {
    session::RevisionTable::put(
        tx,
        &session::Revision {
            session_id: owner.into(),
            revision,
            parent_revision: (revision > 0).then(|| revision - 1),
            manifest_digest: digest,
            covered_through_message_id: None,
            covered_through_seq: None,
            activation_event_id: None,
            activation_sequence: None,
            time_created: 1,
        },
    )
}

fn summary_digest(index: i64) -> LosslessString {
    format!("{index:064x}").into()
}

fn has_summary(store: &Store, index: i64) -> bool {
    store
        .snapshot()
        .unwrap()
        .get::<session::ManifestTable>(&tuple_key(&[KeyPart::String(&summary_digest(index))]))
        .unwrap()
        .is_some()
}

fn reclaim_once(store: &Store) -> bool {
    store.submit(session::reclaim_next).unwrap().wait().unwrap()
}

#[test]
fn deleting_a_session_with_thousands_of_compactions_finishes_in_small_writes() {
    const COMPACTIONS: i64 = 12_000;
    let store = new_store();
    store
        .submit(|tx| {
            for id in ["s1", "kept"] {
                session::SessionTable::put(tx, &make_session(id.into()))?;
            }
            put_summary(tx, &summary_digest(0))?;
            put_revision(tx, "kept", 0, Some(summary_digest(0)))
        })
        .unwrap()
        .wait()
        .unwrap();
    for start in (0..COMPACTIONS).step_by(1_000) {
        store
            .submit(move |tx| {
                for index in start..start + 1_000 {
                    let digest = summary_digest(index);
                    put_summary(tx, &digest)?;
                    put_revision(tx, "s1", index, Some(digest.clone()))?;
                    session::JobTable::put(
                        tx,
                        &session::Job {
                            id: format!("cmp_{index:06}").into(),
                            session_id: "s1".into(),
                            legacy_input_id: None,
                            trigger: "manual".into(),
                            requested_through_message_id: "msg_1".into(),
                            requested_through_seq: 1,
                            base_context_revision: index,
                            target_max_input_tokens: Some(100),
                            config_digest: Some(digest_hex('c')),
                            status: "ended".into(),
                            lease_owner: None,
                            lease_expires_at: None,
                            attempts: 1,
                            manifest_digest: Some(digest),
                            error_code: None,
                            error_message: None,
                            time_created: 1,
                            time_started: Some(1),
                            time_ended: Some(2),
                            usage_anchor: None,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    }
    assert!(
        store
            .submit(|tx| session::delete(tx, &"s1".into()))
            .unwrap()
            .wait()
            .unwrap()
    );
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<session::SessionTable>(&tuple_key(&[KeyPart::String(&"s1".into())]))
            .unwrap()
            .is_none()
    );
    let mut writes = 0;
    while reclaim_once(&store) {
        writes += 1;
        assert!(writes < 1_000, "the deletion never finishes");
    }
    let snapshot = store.snapshot().unwrap();
    assert!(
        snapshot
            .scan::<session::JobTable>(Bound::Unbounded, Bound::Unbounded, 1)
            .unwrap()
            .is_empty()
    );
    let revisions = snapshot
        .scan::<session::RevisionTable>(Bound::Unbounded, Bound::Unbounded, 2)
        .unwrap();
    assert_eq!(revisions.len(), 1);
    assert_eq!(revisions[0].session_id, "kept".into());
    let summaries = snapshot
        .scan::<session::ManifestTable>(Bound::Unbounded, Bound::Unbounded, 2)
        .unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].digest, summary_digest(0));
}

#[test]
fn a_summary_used_again_while_a_deletion_is_finished_is_kept() {
    for writes_before in 0..4 {
        let store = new_store();
        store
            .submit(|tx| {
                for id in ["s1", "s2"] {
                    session::SessionTable::put(tx, &make_session(id.into()))?;
                }
                for index in [1, 2] {
                    put_summary(tx, &summary_digest(index))?;
                    put_revision(tx, "s1", index - 1, Some(summary_digest(index)))?;
                }
                session::delete(tx, &"s1".into())
            })
            .unwrap()
            .wait()
            .unwrap();
        for _ in 0..writes_before {
            reclaim_once(&store);
        }
        store
            .submit(|tx| {
                put_summary(tx, &summary_digest(1))?;
                put_revision(tx, "s2", 0, Some(summary_digest(1)))
            })
            .unwrap()
            .wait()
            .unwrap();
        while reclaim_once(&store) {}
        assert!(has_summary(&store, 1), "lost after {writes_before} writes");
        assert!(!has_summary(&store, 2));
    }
}
