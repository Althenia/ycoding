mod child_output {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/child_output/mod.rs"
    ));
}

mod common;

use redb::{ReadableDatabase, ReadableTable, TableDefinition, TableHandle};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use ycoding_schema::{JsonValue, LosslessString, parse_json};
use ycoding_store::{
    Catalog, KeyPart, Metadata, Options, Store, TableDeclaration, TableSpec,
    analytics::{BATCH_SIZE, Maintenance, facts},
    backup, database_format, mcp_events, model_incident,
    native::{self, DatabaseKind},
    project, resources, session,
    session::Document,
    tuple_key,
    upgrade::{self, Outcome, Predecessor},
    usage_cells,
};

const BOUND: &[u8] = &[
    0, 0, 0, 0, 0, 0, 0, 5, 0, b'b', 0, b'o', 0, b'u', 0, b'n', 0, b'd',
];
const REWRITTEN: [&str; 4] = [
    "session",
    "session_task",
    "session_compaction_job",
    "session_provider_request",
];
const ADDED_BEFORE_ANALYTICS: [&str; 18] = [
    "usage_analytics_request",
    "usage_analytics_request_time_created_id_idx",
    "model_incident",
    "model_incident_time_created_id_idx",
    "model_incident_model_time_idx",
    "model_incident_model_agent_time_idx",
    "model_incident_guidance_idx",
    "model_incident_request_idx",
    "model_guidance_clear",
    "mcp_event_subscription",
    "mcp_event_subscription_identity_idx",
    "mcp_event_subscription_session_idx",
    "mcp_event_subscription_expiry_idx",
    "mcp_event_outbox",
    "mcp_event_outbox_id_idx",
    "mcp_event_outbox_dedupe_idx",
    "mcp_event_outbox_dispatch_idx",
    "mcp_event_outbox_subscription_seq_idx",
];
const SESSIONS: usize = 1_200;
const NOW: i64 = 1_000;
const ADDED_SINCE_USAGE: &[&str] = &[
    "session_collection_page",
    "session_collection_overflow",
    "session_attachment_reference",
    "model_incident_rollup",
    "model_incident_bucket",
    "model_incident_point",
    "model_incident_guidance_request",
    "usage_cell",
    "usage_cell_leaf",
    "usage_cell_sample",
    "usage_cell_unpriced",
    "usage_cell_backfill",
    "coordination_group",
    "coordination_member",
    "coordination_work_archive",
    "usage_fact",
    "usage_fact_backfill",
    "consumer_cursor",
    "workspace_view",
    "workspace_view_source",
    "external_invocation",
    "session_admission_receipt",
    "session_attachment_retirement",
    "provider_quota_snapshot",
    "provider_quota_sample",
];

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "ycoding-core-upgrade-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn database(&self) -> PathBuf {
        self.0.join("ycoding.redb")
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Dump = BTreeMap<String, Vec<(Vec<u8>, Vec<u8>)>>;

fn dump(path: &Path) -> Dump {
    let database = redb::ReadOnlyDatabase::open(path).unwrap();
    let read = database.begin_read().unwrap();
    let names = read
        .list_tables()
        .unwrap()
        .map(|table| table.name().to_owned())
        .collect::<Vec<_>>();
    names
        .into_iter()
        .map(|name| {
            let rows = read
                .open_table(TableDefinition::<&[u8], &[u8]>::new(&name))
                .unwrap()
                .iter()
                .unwrap()
                .map(|entry| {
                    let (key, value) = entry.unwrap();
                    (key.value().to_vec(), value.value().to_vec())
                })
                .collect();
            (name, rows)
        })
        .collect()
}

fn metadata_value(dump: &Dump, key: &str) -> Vec<u8> {
    dump["storage_metadata"]
        .iter()
        .find(|(name, _)| name == key.as_bytes())
        .map(|(_, value)| value.clone())
        .unwrap()
}

fn target() -> Catalog {
    native::catalog(DatabaseKind::Core)
}

fn without(names: &[&str]) -> Catalog {
    let tables = common::with_removed(target().tables())
        .into_iter()
        .filter(|table| !names.contains(&table.name) && !ADDED_SINCE_USAGE.contains(&table.name))
        .collect::<Vec<_>>();
    Catalog::new(1, Box::leak(tables.into_boxed_slice()))
}

fn before_incidents() -> Catalog {
    without(&[
        "model_incident",
        "model_guidance_clear",
        "mcp_event_subscription",
        "mcp_event_outbox",
    ])
}

fn before_mcp_events() -> Catalog {
    without(&["mcp_event_subscription", "mcp_event_outbox"])
}

fn before_analytics() -> Catalog {
    without(&[
        "model_incident",
        "model_guidance_clear",
        "usage_analytics_request",
        "mcp_event_subscription",
        "mcp_event_outbox",
    ])
}

fn identity() -> Metadata {
    Metadata::new([5; 16], 3)
}

fn added_since_usage() -> Vec<&'static str> {
    target()
        .tables()
        .iter()
        .filter(|table| {
            ADDED_SINCE_USAGE.contains(&table.name)
                || table.name.starts_with("session_transcript_")
                || ycoding_store::session::prepared::TABLES.contains(table)
                || table.name.starts_with("session_diagnostic_")
        })
        .flat_map(|table| {
            std::iter::once(table.name).chain(table.indexes.iter().map(|index| index.name))
        })
        .chain([
            "session_message_captured_idx",
            "credential_integration_created_idx",
        ])
        .collect()
}

fn historical_receipt() -> native::Report {
    native::Report {
        source_fingerprint: "a".repeat(64),
        source_bytes: 13,
        importer_version: 2,
        tables: vec![],
        latency_high_water: None,
    }
}

fn s(value: &str) -> LosslessString {
    value.into()
}

fn json(text: &str) -> JsonValue {
    parse_json(text).unwrap()
}

fn session_row(id: &str, parent: Option<&str>) -> session::Session {
    session::Session {
        id: s(id),
        project_id: s("prj_one"),
        workspace_id: None,
        parent_id: parent.map(s),
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: s("/project"),
        path: None,
        title: s(id),
        cost: 1.5,
        tokens_input: 3,
        tokens_output: 4,
        tokens_reasoning: 0,
        tokens_cache_read: 0,
        tokens_cache_write: 0,
        revert: None,
        permission: None,
        autonomy: Some(json(r#"{"mode":"normal","yolo":1}"#)),
        autonomy_revision: 2,
        orchestration_revision: 0,
        agent: Some(s("build")),
        model: Some(Document::new(json(r#"{"providerID":"openai","id":"gpt"}"#)).unwrap()),
        profile_binding: None,
        daybreak: None,
        time_created: 1,
        time_updated: 2,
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

fn revision() -> session::Revision {
    session::Revision {
        session_id: s("ses_root"),
        revision: 0,
        parent_revision: None,
        manifest_digest: None,
        covered_through_message_id: None,
        covered_through_seq: None,
        activation_event_id: None,
        activation_sequence: None,
        time_created: 0,
    }
}

fn task() -> session::Task {
    session::Task {
        session_id: s("ses_child"),
        parent_id: s("ses_root"),
        parent_assistant_message_id: Some(s("msg_assistant")),
        tool_call_id: Some(s("call_one")),
        source: Some(
            Document::from_domain(&ycoding_schema::tool_invocation::Source::Assistant(
                ycoding_schema::tool_invocation::AssistantSource {
                    message_id: ycoding_schema::session_message::Id::new("msg_assistant").unwrap(),
                    call_id: s("call_one"),
                },
            ))
            .unwrap(),
        ),
        invocation_id: Some(s("call_one")),
        input_id: s("msg_input"),
        description: s("child"),
        agent: s("build"),
        model: Document::new(json(r#"{"providerID":"openai","id":"gpt"}"#)).unwrap(),
        prompt_digest: s(&"a".repeat(64)),
        background: 1,
        delivery: s("steer"),
        state: s("running"),
        progress: None,
        progress_time: None,
        question_id: None,
        question: None,
        question_data: None,
        question_time: None,
        attempt_started: 1,
        owner_pid: Some(7),
        owner_started: Some(s("started")),
        revision: 0,
        time_created: 1,
        time_updated: 1,
        usage_anchor: None,
    }
}

fn job() -> session::Job {
    session::Job {
        id: s("cmp_one"),
        session_id: s("ses_root"),
        legacy_input_id: None,
        trigger: s("manual"),
        requested_through_message_id: s("msg_input"),
        requested_through_seq: 0,
        base_context_revision: 0,
        target_max_input_tokens: Some(0),
        config_digest: Some(s(&"b".repeat(64))),
        status: s("pending"),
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
    }
}

fn request() -> resources::Request {
    resources::Request {
        id: s("prq_one"),
        session_id: s("ses_root"),
        input_id: None,
        assistant_message_id: None,
        connection_identity_digest: None,
        source: s("step"),
        agent: s("build"),
        model: Document::new(json(r#"{"providerID":"openai","id":"gpt"}"#)).unwrap(),
        route_id: s("route"),
        prompt_cache_key: s("key"),
        system_digest: s("system"),
        tool_digest: s("tools"),
        request: 1,
        attempts: 1,
        invalidation: s("first-request"),
        continuation: s("full"),
        usage_reported: None,
        cache_read_reported: None,
        cache_write_reported: None,
        timing: None,
        cost: Some(0.25),
        tokens: Document::new(json(
            r#"{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}"#,
        ))
        .unwrap(),
        time_created: 5,
        usage_anchor: None,
        outcome: None,
    }
}

fn message() -> session::Message {
    session::Message {
        id: s("msg_assistant"),
        session_id: s("ses_root"),
        type_: s("assistant"),
        seq: 1,
        time_created: 1,
        time_updated: 1,
        data: json(r#"{"agent":"build","model":{"providerID":"openai","id":"gpt"}}"#),
    }
}

fn sessions() -> Vec<session::Session> {
    let mut rows = vec![
        session_row("ses_root", None),
        session_row("ses_child", Some("ses_root")),
    ];
    rows.extend((0..SESSIONS).map(|index| session_row(&format!("ses_bulk_{index:05}"), None)));
    rows
}

fn seed_project(store: &Store) {
    store
        .submit(|tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: s("prj_one"),
                    worktree: s("/project"),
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
}

fn seed(store: &Store) {
    seed_project(store);
    for chunk in sessions().chunks(300) {
        let chunk = chunk.to_vec();
        store
            .submit(move |tx| {
                chunk
                    .iter()
                    .try_for_each(|row| session::SessionTable::insert(tx, row))
            })
            .unwrap()
            .wait()
            .unwrap();
    }
    store
        .submit(|tx| {
            session::RevisionTable::insert(tx, &revision())?;
            session::TaskTable::insert(tx, &task())?;
            session::JobTable::insert(tx, &job())?;
            resources::RequestTable::insert(tx, &request())?;
            session::MessageTable::insert(tx, &message())?;
            resources::KvTable::insert(
                tx,
                &resources::Kv {
                    key: s("setting"),
                    value: Document::new(json(r#"{"kept":true}"#)).unwrap(),
                    time_created: 1,
                    time_updated: 1,
                },
            )?;
            session::append(tx, &session::NewEvent {
                id: s("evt_coordination_history"), aggregate_id: s("cgrp_history"), created: 1,
                type_: s("coordination.group.created"),
                data: json(r#"{"groupID":"cgrp_history","revision":0,"name":"History only","masterSessionID":"ses_root","memberSessionIDs":[],"settings":{"concurrency":null}}"#),
            }, None)?;
            tx.put::<native::ProvenanceTable>(&historical_receipt())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn create(path: &Path, catalog: Catalog) {
    let store = Store::initialize(path, Options::core(), catalog, identity()).unwrap();
    if catalog.version == target().version && catalog.tables() == target().tables() {
        seed(&store);
        store.shutdown().unwrap();
        return;
    }
    store.shutdown().unwrap();
    let current = path.with_extension("seed.redb");
    let seed_store = Store::initialize(&current, Options::core(), target(), identity()).unwrap();
    seed(&seed_store);
    seed_store.shutdown().unwrap();
    let predecessor = dump(path);
    let database = redb::Database::open(path).unwrap();
    let write = database.begin_write().unwrap();
    for (name, rows) in dump(&current) {
        if name == "storage_metadata" || !predecessor.contains_key(&name) {
            continue;
        }
        let mut table = write
            .open_table(TableDefinition::<&[u8], &[u8]>::new(&name))
            .unwrap();
        for (key, value) in rows {
            table.insert(key.as_slice(), value.as_slice()).unwrap();
        }
    }
    write.commit().unwrap();
    drop(database);
    strip_origin(path);
}

fn strip_legacy_task(path: &Path) {
    fn str_len(bytes: &[u8], offset: usize) -> usize {
        let count = i64::from_be_bytes(bytes[offset..offset + 8].try_into().unwrap()) as usize;
        8 + count * 2
    }
    fn skip_json(bytes: &[u8], offset: &mut usize) {
        let tag = bytes[*offset];
        *offset += 1;
        match tag {
            0..=2 => {}
            3 => *offset += 8,
            4 => *offset += str_len(bytes, *offset),
            5 => {
                let count =
                    i64::from_be_bytes(bytes[*offset..*offset + 8].try_into().unwrap()) as usize;
                *offset += 8;
                for _ in 0..count {
                    skip_json(bytes, offset);
                }
            }
            6 => {
                let count =
                    i64::from_be_bytes(bytes[*offset..*offset + 8].try_into().unwrap()) as usize;
                *offset += 8;
                for _ in 0..count {
                    *offset += str_len(bytes, *offset);
                    skip_json(bytes, offset);
                }
            }
            other => panic!("unexpected json tag {other}"),
        }
    }
    let database = redb::Database::open(path).unwrap();
    let write = database.begin_write().unwrap();
    {
        let mut table = write
            .open_table(TableDefinition::<&[u8], &[u8]>::new("session_task"))
            .unwrap();
        let rows = table
            .iter()
            .unwrap()
            .map(|entry| {
                let (key, value) = entry.unwrap();
                (key.value().to_vec(), value.value().to_vec())
            })
            .collect::<Vec<_>>();
        for (key, encoded) in rows {
            let encoded = common::unwrap_framed(&encoded);
            let mut offset = 1;
            offset += str_len(&encoded, offset);
            offset += str_len(&encoded, offset);
            let mut legacy = Vec::with_capacity(encoded.len());
            legacy.extend_from_slice(&encoded[..offset]);
            assert_eq!(encoded[offset], 1);
            offset += 1;
            let msg_len = str_len(&encoded, offset);
            legacy.extend_from_slice(&encoded[offset..offset + msg_len]);
            offset += msg_len;
            assert_eq!(encoded[offset], 1);
            offset += 1;
            let call_len = str_len(&encoded, offset);
            legacy.extend_from_slice(&encoded[offset..offset + call_len]);
            offset += call_len;
            if encoded[offset] == 1 {
                offset += 1;
                skip_json(&encoded, &mut offset);
            } else {
                assert_eq!(encoded[offset], 0);
                offset += 1;
            }
            if encoded[offset] == 1 {
                offset += 1;
                offset += str_len(&encoded, offset);
            } else {
                assert_eq!(encoded[offset], 0);
                offset += 1;
            }
            legacy.extend_from_slice(&encoded[offset..]);
            table.insert(key.as_slice(), legacy.as_slice()).unwrap();
        }
    }
    write.commit().unwrap();
}

fn strip_origin(path: &Path) {
    let database = redb::Database::open(path).unwrap();
    let write = database.begin_write().unwrap();
    {
        let mut table = write
            .open_table(TableDefinition::<&[u8], &[u8]>::new("session"))
            .unwrap();
        let rows = table
            .iter()
            .unwrap()
            .map(|entry| {
                let (key, value) = entry.unwrap();
                (key.value().to_vec(), value.value().to_vec())
            })
            .collect::<Vec<_>>();
        for (key, value) in rows {
            let mut value = common::unwrap_framed(&value);
            assert_eq!(value[0], 2);
            value[0] = 1;
            assert_eq!(value.pop(), Some(0));
            assert!(value.ends_with(BOUND));
            value.truncate(value.len() - BOUND.len());
            assert_eq!(value.pop(), Some(0));
            table.insert(key.as_slice(), value.as_slice()).unwrap();
        }
    }
    write.commit().unwrap();
    drop(database);
    strip_legacy_task(path);
}

fn v10_tables() -> impl Iterator<Item = TableDeclaration> {
    target().tables().iter().copied().filter(|table| {
        !matches!(
            table.name,
            "coordination_work_archive"
                | "session_diagnostic_history"
                | "session_diagnostic_totals"
                | "session_diagnostic_skill"
                | "session_skill_winner"
                | "session_skill_barrier"
                | "session_request_account"
                | "session_request_reset"
                | "session_collection_overflow"
                | "model_incident_rollup"
                | "model_incident_bucket"
                | "model_incident_point"
                | "model_incident_guidance_request"
        )
    })
}

#[test]
fn work_archive_upgrade_preserves_v10_rows_and_refuses_downgrade() {
    let directory = Directory::new();
    let path = directory.database();
    let previous = Catalog::new(10, v10_tables().collect::<Vec<_>>().leak());
    assert_eq!(previous.tables().len(), 72);
    let store = Store::initialize(&path, Options::core(), previous, identity()).unwrap();
    seed(&store);
    assert_eq!(
        store.prepare_pruning(NOW, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
    prune_setting(&path);
    let before = dump(&path);
    let history = backup::path(&path);
    let history_before = dump(&history);
    let marker = std::fs::read(backup::marker(&path)).unwrap();
    assert_ne!(before["kv"], history_before["kv"]);
    assert_eq!(
        metadata_value(&before, "catalog_version"),
        10u64.to_be_bytes()
    );
    assert_eq!(before["session"].len(), SESSIONS + 2);
    assert_eq!(before["session_task"].len(), 1);

    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::ReadProjections)
    );
    let after = dump(&path);
    assert_eq!(
        metadata_value(&after, "catalog_version"),
        14u64.to_be_bytes()
    );
    assert!(after["coordination_work_archive"].is_empty());
    assert!(after["coordination_work_archive_task_idx"].is_empty());
    for (name, rows) in &before {
        if name != "storage_metadata" {
            assert_eq!(after.get(name), Some(rows), "{name}");
        }
    }
    assert!(matches!(
        Store::open(&path, Options::core(), previous),
        Err(ycoding_store::Error::Incompatible("table catalog mismatch"))
    ));
    assert_eq!(dump(&path), after);
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    let copy = versioned_copy(&path, 14);
    let history_copy = versioned_copy(&history, 14);
    assert_eq!(dump(&copy), before);
    assert_eq!(dump(&history_copy), history_before);
    let history_after = dump(&history);
    for table in ["session", "session_task"] {
        assert_eq!(history_after[table], after[table]);
        assert_eq!(history_before[table], before[table]);
    }
    let check = |file: &Path, catalog: Catalog| {
        let store = Store::open(file, Options::core(), catalog).unwrap();
        assert_eq!(store.metadata(), &identity());
        assert_eq!(store.catalog().version, catalog.version);
        assert_eq!(
            store
                .prepare_pruning(NOW + 1, |_| panic!("must reuse the existing backup"))
                .unwrap(),
            backup::Status::Ready
        );
        let snapshot = store.snapshot().unwrap();
        let child = session_row("ses_child", Some("ses_root"));
        let key = session::SessionTable::primary_key(&child);
        assert_eq!(
            snapshot.get::<session::SessionTable>(&key).unwrap(),
            Some(child)
        );
        assert_eq!(
            snapshot.get::<session::TaskTable>(&key).unwrap(),
            Some(task())
        );
        drop(snapshot);
        store.shutdown().unwrap();
    };
    check(&path, target());
    let family = || {
        [
            &path,
            &history,
            &backup::marker(&path),
            &copy,
            &history_copy,
        ]
        .map(|file| std::fs::read(file).unwrap())
    };
    let upgraded = family();
    let rollback = Directory::new();
    let restored = rollback.database();
    let restored_history = backup::path(&restored);
    place(&copy, &restored);
    place(&history_copy, &restored_history);
    std::fs::write(backup::marker(&restored), &marker).unwrap();
    check(&restored, previous);
    assert_eq!(dump(&restored), before);
    assert_eq!(dump(&restored_history), history_before);
    assert_eq!(std::fs::read(backup::marker(&restored)).unwrap(), marker);
    assert!(!versioned_copy(&restored, 14).exists());
    assert!(!versioned_copy(&restored_history, 14).exists());
    assert!(
        family() == upgraded,
        "restore changed the upgraded family or rollback copies"
    );
}

#[test]
fn isolated_collection_upgrade_preserves_v9_rows_and_projects_only_current_items() {
    let directory = Directory::new();
    let path = directory.database();
    let tables = v10_tables()
        .filter(|table| {
            !matches!(
                table.name,
                "session_collection_page" | "session_attachment_reference"
            )
        })
        .map(upgrade::before_read_projections)
        .collect::<Vec<_>>();
    let previous = Catalog::new(9, tables.leak());
    let store = Store::initialize(&path, Options::core(), previous, identity()).unwrap();
    seed(&store);
    store.submit(|tx| {
        let digest = "a".repeat(64);
        let attachment = json(&format!(r#"{{"text":"queued","files":[{{"mime":"text/plain","content":{{"type":"managed","digest":"{digest}","bytes":4,"path":"attachments/sha256/aa/{digest}"}}}}]}}"#));
        for (seq, kind, data) in [
            (2, "assistant", r#"{"content":[{"type":"tool","name":"execute"}]}"#),
            (3, "synthetic", r#"{"metadata":{"kind":"answer"}}"#),
            (4, "assistant", r#"{"content":[{"type":"tool","name":"read"}]}"#),
            (5, "synthetic", r#"{"metadata":{"kind":"message"}}"#),
            (6, "synthetic", r#"{"metadata":{"kind":"message"}}"#),
        ] {
            let mut row = message();
            row.id = if seq == 5 { s("msg_task_send_example") } else { format!("msg_captured_{seq}").into() };
            row.seq = seq;
            row.type_ = kind.into();
            row.data = json(data);
            session::MessageTable::insert(tx, &row)?;
        }
        for (id, integration) in [("one", Some("sample")), ("two", Some("sample")), ("three", Some("")), ("four", None)] {
            resources::CredentialTable::insert(tx, &resources::Credential {
                id: s(id), integration_id: integration.map(s), label: s("synthetic"),
                value: resources::Secret::new(json(r#"{"type":"key","key":"synthetic"}"#))?,
                connector_id: None, method_id: None, active: None, generation: 1,
                account_generation: 1, time_created: 1, time_updated: 1,
            })?;
        }
        for index in (0..130).rev() {
            session::PendingTable::insert(tx, &session::Pending {
                id: format!("msg_{index}").into(), session_id: s("ses_root"), type_: s("user"),
                data: if index == 76 { attachment.clone() } else { json(r#"{"text":"queued"}"#) }, delivery: Some(s("queue")), admitted_seq: index, time_created: 1,
            })?;
            session::TodoTable::insert(tx, &session::Todo {
                session_id: s("ses_root"), content: format!("task {index}").into(), status: s("pending"),
                priority: s("medium"), position: index, time_created: 1, time_updated: 1,
            })?;
        }
        Ok(())
    }).unwrap().wait().unwrap();
    store.shutdown().unwrap();
    let before = dump(&path);
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::SessionDiagnostics)
    );
    let after = dump(&path);
    assert_eq!(after["session_collection_page"].len(), 8);
    assert_eq!(after["session_message_captured_idx"].len(), 3);
    assert_eq!(after["session_attachment_reference"].len(), 1);
    assert_eq!(after["credential_integration_created_idx"].len(), 2);
    for (name, rows) in &before {
        if name != "storage_metadata" {
            assert_eq!(after.get(name), Some(rows), "{name}");
        }
    }
    assert_eq!(dump(&versioned_copy(&path, target().version)), before);
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(dump(&path), after);
    let reopened = open(&path);
    let owner = s("ses_root");
    let snapshot = reopened.snapshot().unwrap();
    let pending = session::collection::pending(&snapshot, &owner).unwrap();
    let todos = session::collection::todos(&snapshot, &owner).unwrap();
    assert_eq!((pending.len(), todos.len()), (130, 130));
    assert_eq!(pending[129].id, s("msg_129"));
    assert_eq!(todos[64].content, s("task 64"));
    let digest = s(&"a".repeat(64));
    assert_eq!(
        session::attachment::find(&snapshot, &owner, &digest)
            .unwrap()
            .unwrap()
            .content
            .digest
            .0,
        digest
    );
    let failed = reopened
        .submit(|tx| {
            tx.delete::<session::PendingTable>(&tuple_key(&[KeyPart::String(&s("msg_129"))]))?;
            tx.delete::<session::TodoTable>(&tuple_key(&[
                KeyPart::String(&s("ses_root")),
                KeyPart::I64(64),
            ]))?;
            Err::<(), _>(tx.reject(ycoding_store::Error::Rejected("abort fixture")))
        })
        .unwrap()
        .wait();
    assert!(failed.is_err());
    let unchanged = reopened.snapshot().unwrap();
    assert_eq!(
        session::collection::pending(&unchanged, &owner).unwrap(),
        pending
    );
    assert_eq!(
        session::collection::todos(&unchanged, &owner).unwrap(),
        todos
    );
    drop((snapshot, unchanged));
    let key = tuple_key(&[KeyPart::String(&owner), KeyPart::I64(1), KeyPart::I64(1)]);
    assert!(
        reopened
            .submit(move |tx| tx.delete::<session::collection::PageTable>(&key))
            .unwrap()
            .wait()
            .unwrap()
    );
    assert!(
        session::collection::todos(&reopened.snapshot().unwrap(), &owner).is_err(),
        "truncated a projected collection after a page was lost"
    );
    reopened.shutdown().unwrap();
}

#[test]
fn diagnostics_upgrade_prepares_existing_requests_and_messages_once() {
    let directory = Directory::new();
    let path = directory.database();
    let previous = v10_tables()
        .filter(|table| {
            !matches!(
                table.name,
                "session_diagnostic_message"
                    | "session_diagnostic_request"
                    | "session_collection_page"
                    | "session_attachment_reference"
            )
        })
        .map(upgrade::before_read_projections)
        .collect::<Vec<_>>();
    let previous = Catalog::new(8, Box::leak(previous.into_boxed_slice()));
    let store = Store::initialize(&path, Options::core(), previous, identity()).unwrap();
    seed(&store);
    store.submit(|tx| {
        let mut row = request();
        row.assistant_message_id = Some(message().id);
        row.timing = Some(Document::new(json(r#"{"generatedTokens":42,"observedGenerationDurationNs":1000000000}"#))?);
        resources::RequestTable::put(tx, &row)?;
        let mut measured = message();
        measured.data = json(r#"{"model":{"providerID":"openai","id":"gpt"},"tokens":{"input":1,"output":42,"reasoning":0,"cache":{"read":0,"write":0}},"content":[],"skillDeactivations":[{"skill":"alpha","reason":"conflict_resolved"}]}"#);
        session::MessageTable::put(tx, &measured)
    }).unwrap().wait().unwrap();
    store.shutdown().unwrap();
    let before = dump(&path);
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::ActiveTranscript)
    );
    let after = dump(&path);
    for (name, rows) in &before {
        if name != "storage_metadata" {
            assert_eq!(after.get(name), Some(rows), "{name}");
        }
    }
    for name in [
        "session_diagnostic_message",
        "session_diagnostic_message_measured_idx",
        "session_diagnostic_message_skill_idx",
        "session_diagnostic_request",
        "session_diagnostic_request_sample_idx",
        "session_diagnostic_request_assistant_idx",
        "session_diagnostic_request_step_idx",
    ] {
        assert_eq!(after[name].len(), 1, "{name}");
    }
    assert!(after["session_transcript_rebuild"].is_empty());
    let backup = PathBuf::from(format!(
        "{}.pre-upgrade-v{}-backup",
        path.display(),
        target().version
    ));
    assert_eq!(dump(&backup), before);
    let reopened = open(&path);
    assert_eq!(
        reopened
            .snapshot()
            .unwrap()
            .get::<session::TaskTable>(&session::TaskTable::primary_key(&task()))
            .unwrap(),
        Some(task())
    );
    reopened.shutdown().unwrap();
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(dump(&path), after);
}

#[test]
fn transcript_catalog_upgrade_keeps_existing_sessions_tasks_and_messages() {
    let directory = Directory::new();
    let path = directory.database();
    let previous = v10_tables()
        .filter(|table| !table.name.starts_with("session_transcript_"))
        .filter(|table| !table.name.starts_with("session_diagnostic_"))
        .filter(|table| {
            !matches!(
                table.name,
                "session_collection_page" | "session_attachment_reference"
            )
        })
        .map(upgrade::before_read_projections)
        .collect::<Vec<_>>();
    let previous = Catalog::new(7, Box::leak(previous.into_boxed_slice()));
    let store = Store::initialize(&path, Options::core(), previous, identity()).unwrap();
    seed(&store);
    let snapshot = store.snapshot().unwrap();
    let task_key = session::TaskTable::primary_key(&task());
    let message_key = session::MessageTable::primary_key(&message());
    let session_key = session::SessionTable::primary_key(&sessions()[0]);
    let expected_session = snapshot
        .get::<session::SessionTable>(&session_key)
        .unwrap()
        .unwrap();
    let expected_task = snapshot
        .get::<session::TaskTable>(&task_key)
        .unwrap()
        .unwrap();
    let expected_message = snapshot
        .get::<session::MessageTable>(&message_key)
        .unwrap()
        .unwrap();
    drop(snapshot);
    store.shutdown().unwrap();
    let before = dump(&path);
    assert!(!before.contains_key(session::TranscriptRebuildTable::NAME));

    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::ProviderQuota)
    );
    let store = open(&path);
    let snapshot = store.snapshot().unwrap();
    assert_eq!(
        snapshot.get::<session::SessionTable>(&session_key).unwrap(),
        Some(expected_session)
    );
    assert_eq!(
        snapshot.get::<session::TaskTable>(&task_key).unwrap(),
        Some(expected_task)
    );
    assert_eq!(
        snapshot.get::<session::MessageTable>(&message_key).unwrap(),
        Some(expected_message)
    );
    let marker = snapshot
        .get::<session::TranscriptRebuildTable>(&[])
        .unwrap()
        .unwrap();
    assert!(marker.message_after.is_none());
    assert!(marker.session_after.is_none());
    assert_eq!(marker.messages_done, 0);
    drop(snapshot);
    store.shutdown().unwrap();

    let after = dump(&path);
    for (name, rows) in &before {
        if name != "storage_metadata" {
            assert_eq!(after.get(name), Some(rows), "{name}");
        }
    }
    let backup = PathBuf::from(format!(
        "{}.pre-upgrade-v{}-backup",
        path.display(),
        target().version
    ));
    assert_eq!(dump(&backup), before);
    let reopened = open(&path);
    let snapshot = reopened.snapshot().unwrap();
    let marker = snapshot
        .get::<session::TranscriptRebuildTable>(&[])
        .unwrap()
        .unwrap();
    assert!(marker.message_after.is_none());
    assert!(marker.session_after.is_none());
    assert_eq!(marker.messages_done, 0);
    drop(snapshot);
    reopened.shutdown().unwrap();
    assert_eq!(run(&path).unwrap(), Outcome::Current);
}

#[test]
fn the_current_catalog_registers_new_usage_tables_only_in_core() {
    let current = target();
    assert_eq!(current.version, 14);
    assert_eq!(current.tables().len(), 85);
    let predecessor = without(&[]);
    assert_eq!(predecessor.tables().len(), 58);
    assert_eq!(
        predecessor
            .tables()
            .iter()
            .map(|table| table.indexes.len())
            .sum::<usize>(),
        73
    );
    for name in ADDED_SINCE_USAGE {
        assert_eq!(
            current
                .tables()
                .iter()
                .filter(|table| table.name == *name)
                .count(),
            1,
            "{name}"
        );
    }
    for name in [
        "coordination_group_master_idx",
        "coordination_group_updated_idx",
        "coordination_member_session_idx",
        "coordination_member_owner_idx",
        "coordination_work_archive_task_idx",
    ] {
        assert!(added_since_usage().contains(&name), "{name}");
    }
    let mut bootstrap = native::catalog(DatabaseKind::Bootstrap)
        .tables()
        .iter()
        .map(|table| table.name)
        .collect::<Vec<_>>();
    bootstrap.sort();
    let mut expected = vec![
        database_format::MigrationTable::NAME,
        database_format::DatabaseFormatTable::NAME,
        native::ProvenanceTable::NAME,
    ];
    expected.sort();
    assert_eq!(bootstrap, expected);
    for kind in [DatabaseKind::Bootstrap, DatabaseKind::Meeting] {
        assert!(
            native::catalog(kind)
                .tables()
                .iter()
                .all(|table| !ADDED_SINCE_USAGE.contains(&table.name))
        );
    }
}

fn to_predecessor_layout(path: &Path) {
    let database = redb::Database::open(path).unwrap();
    let write = database.begin_write().unwrap();
    for name in REWRITTEN {
        let mut table = write
            .open_table(TableDefinition::<&[u8], &[u8]>::new(name))
            .unwrap();
        let rows = table
            .iter()
            .unwrap()
            .map(|entry| {
                let (key, value) = entry.unwrap();
                (key.value().to_vec(), value.value().to_vec())
            })
            .collect::<Vec<_>>();
        assert!(!rows.is_empty(), "{name}");
        for (key, value) in rows {
            let mut value = common::unwrap_framed(&value);
            if name == resources::RequestTable::NAME {
                value = common::legacy_request(value, 1);
            }
            assert_eq!(value.pop(), Some(0), "{name}");
            table.insert(key.as_slice(), value.as_slice()).unwrap();
        }
    }
    write.commit().unwrap();
}

#[test]
fn provider_request_versions_preserve_reported_usage_without_inventing_cache_writes() {
    use resources::RequestTable;

    let mut row = request();
    row.outcome = Some(s("completed"));
    row.usage_reported = Some(1);
    row.tokens = Document::new(json(r#"{"input":0.125,"output":1,"reasoning":0,"cache":{"read":0,"write":0,"other":true},"extra":[1,2]}"#)).unwrap();
    let plain = RequestTable::encode(&row).unwrap();
    for reported in [Some(0), Some(1), None] {
        row.cache_write_reported = reported;
        let bytes = RequestTable::encode(&row).unwrap();
        assert_eq!(bytes[0] & !0x80, 3);
        assert_eq!(RequestTable::decode(&bytes).unwrap(), row);
        let alpha = common::alpha_request(common::unwrap_framed(&plain), reported);
        assert_eq!(RequestTable::decode(&alpha).unwrap(), row);
        assert!(RequestTable::decode(&alpha[..alpha.len() - 1]).is_err());
    }

    row.cache_write_reported = None;
    let v3 = common::legacy_request(
        common::unwrap_framed(&RequestTable::encode(&row).unwrap()),
        3,
    );
    assert_eq!(RequestTable::decode(&v3).unwrap(), row);
    row.usage_reported = None;
    let v2 = common::legacy_request(
        common::unwrap_framed(&RequestTable::encode(&row).unwrap()),
        2,
    );
    assert_eq!(RequestTable::decode(&v2).unwrap(), row);
}

fn cell_shape(data: &[u8], counts: i64, amounts: i64) -> Option<usize> {
    data.windows(16 + 8 * counts as usize)
        .position(|w| w.starts_with(&counts.to_be_bytes()) && w.ends_with(&amounts.to_be_bytes()))
}

fn alpha_cell(bytes: &[u8], writes: i64, reads: i64, input: i64) -> Vec<u8> {
    let mut raw = common::unwrap_framed(bytes);
    if let Some(at) = cell_shape(&raw, 18, 11) {
        raw[at..at + 8].copy_from_slice(&20_i64.to_be_bytes());
        let pos = at + 19 * 8;
        raw.splice(
            pos..pos + 8,
            [writes, reads, 12].into_iter().flat_map(i64::to_be_bytes),
        );
        let mut end = at + 22 * 8;
        for _ in 0..11 {
            let tag = raw[end];
            end += 1;
            if tag != 1 {
                end += 8;
                end += raw[end..]
                    .iter()
                    .position(|v| *v == if tag == 2 { 0 } else { 255 })
                    .unwrap()
                    + 1;
            }
        }
        raw.splice(
            end..end,
            ycoding_store::Decimal::from_i64(input).to_bytes().unwrap(),
        );
    } else {
        let at = cell_shape(&raw, 20, 12).unwrap();
        raw[at + 19 * 8..at + 20 * 8].copy_from_slice(&writes.to_be_bytes());
    }
    raw
}

#[test]
fn reopening_alpha_usage_realigns_mixed_and_cache_only_inputs_from_retained_requests() {
    use resources::{RequestTable, UsageAnalyticsRequestTable};
    use usage_cells::{CellTable, LeafTable};
    use ycoding_store::Decimal;
    for partial in [false, true] {
        let directory = Directory::new();
        let path = directory.database();
        let store = Store::initialize(&path, Options::core(), target(), identity()).unwrap();
        seed_project(&store);
        let mut first = request();
        first.usage_reported = Some(1);
        first.cache_read_reported = Some(1);
        first.tokens = Document::new(json(
            r#"{"input":600,"output":3,"reasoning":0,"cache":{"read":700,"write":100}}"#,
        ))
        .unwrap();
        let mut other = request();
        other.id = s("prq_two");
        other.request = 2;
        other.cache_read_reported = Some(i64::from(partial));
        other.usage_reported = Some(i64::from(!partial));
        if partial {
            other.cost = None;
            other.tokens = Document::new(json(
                r#"{"input":0,"output":0,"reasoning":0,"cache":{"read":20,"write":0}}"#,
            ))
            .unwrap();
        }
        store
            .submit(move |tx| {
                session::SessionTable::insert(tx, &session_row("ses_root", None))?;
                for row in [first, other] {
                    let mut backend = fact(row.clone(), "[]", "key");
                    backend.usage_reported = row.usage_reported;
                    RequestTable::insert(tx, &row)?;
                    UsageAnalyticsRequestTable::insert(tx, &backend)?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        while !usage_cells::maintain(&store.client()).unwrap() {}
        while usage_cells::consume(&store.client())
            .unwrap()
            .position
            .behind()
            > 0
        {}
        store.shutdown().unwrap();
        let original = dump(&path);
        {
            let db = redb::Database::open(&path).unwrap();
            let tx = db.begin_write().unwrap();
            for name in [
                RequestTable::NAME,
                UsageAnalyticsRequestTable::NAME,
                CellTable::NAME,
                LeafTable::NAME,
            ] {
                let mut table = tx
                    .open_table(TableDefinition::<&[u8], &[u8]>::new(name))
                    .unwrap();
                for (key, bytes) in &original[name] {
                    let raw = if name == CellTable::NAME || name == LeafTable::NAME {
                        let cell = if name == LeafTable::NAME {
                            LeafTable::decode(bytes).unwrap().contribution
                        } else {
                            CellTable::decode(bytes).unwrap()
                        };
                        let amount = match cell.amounts[4].to_f64().unwrap() as i64 {
                            0 => 0,
                            20 => 20,
                            700 => 1400,
                            720 => 1420,
                            other => panic!("unexpected {other}"),
                        };
                        alpha_cell(bytes, cell.counts[0], cell.counts[5], amount)
                    } else {
                        common::alpha_request(common::unwrap_framed(bytes), Some(1))
                    };
                    table.insert(key.as_slice(), raw.as_slice()).unwrap();
                }
            }
            tx.commit().unwrap();
        }
        run(&path).unwrap();
        for _ in 0..2 {
            let store = open(&path);
            while !usage_cells::maintain(&store.client()).unwrap() {}
            let cells = store
                .snapshot()
                .unwrap()
                .scan::<CellTable>(Bound::Unbounded, Bound::Unbounded, 10)
                .unwrap();
            assert_eq!(cells.len(), 7);
            for cell in cells {
                assert_eq!(cell.counts[0], 2);
                assert_eq!(cell.counts[18], 2);
                assert_eq!(cell.counts[5], if partial { 2 } else { 1 });
                assert_eq!(
                    cell.counts[19],
                    if partial { 1 } else { 2 },
                    "cache-only: {partial}"
                );
                assert_eq!(cell.amounts[11], Decimal::from_i64(1400));
                assert_eq!(
                    cell.amounts[4],
                    Decimal::from_i64(if partial { 720 } else { 700 })
                );
            }
            store.shutdown().unwrap();
        }
    }
}

#[test]
fn alpha_usage_and_sealed_history_become_rollback_readable_without_losing_the_next_write() {
    use resources::{RequestTable, UsageAnalyticsRequestTable};
    use usage_cells::{CellTable, LeafTable, SampleTable, UnpricedTable};
    let directory = Directory::new();
    let path = directory.database();
    let store = Store::initialize(&path, Options::core(), target(), identity()).unwrap();
    seed_project(&store);
    let mut req = request();
    req.cache_read_reported = Some(1);
    req.cost = None;
    req.timing = Some(Document::new(json(r#"{"firstOutputMs":2,"totalMs":40}"#)).unwrap());
    req.tokens = Document::new(json(
        r#"{"input":9007199254740992,"output":0,"reasoning":0,"cache":{"read":1,"write":0}}"#,
    ))
    .unwrap();
    let backend = fact(req.clone(), "[]", "key");
    let original = req.clone();
    store
        .submit(move |tx| {
            session::SessionTable::insert(tx, &session_row("ses_root", None))?;
            session::MessageTable::insert(tx, &message())?;
            RequestTable::insert(tx, &original)?;
            UsageAnalyticsRequestTable::insert(tx, &backend)
        })
        .unwrap()
        .wait()
        .unwrap();
    while !usage_cells::maintain(&store.client()).unwrap() {}
    while usage_cells::consume(&store.client())
        .unwrap()
        .position
        .behind()
        > 0
    {}
    store.shutdown().unwrap();
    let names = [
        CellTable::NAME,
        LeafTable::NAME,
        SampleTable::NAME,
        UnpricedTable::NAME,
    ];
    let original = dump(&path);
    {
        let db = redb::Database::open(&path).unwrap();
        let tx = db.begin_write().unwrap();
        for name in [RequestTable::NAME, UsageAnalyticsRequestTable::NAME] {
            let (key, bytes) = &original[name][0];
            let value = common::alpha_request(common::unwrap_framed(bytes), Some(1));
            tx.open_table(TableDefinition::<&[u8], &[u8]>::new(name))
                .unwrap()
                .insert(key.as_slice(), value.as_slice())
                .unwrap();
        }
        for name in names {
            assert!(!original[name].is_empty());
            let mut table = tx
                .open_table(TableDefinition::<&[u8], &[u8]>::new(name))
                .unwrap();
            for (key, bytes) in &original[name] {
                let raw = alpha_cell(bytes, 1, 1, 9_007_199_254_740_993);
                table.insert(key.as_slice(), raw.as_slice()).unwrap();
            }
        }
        tx.commit().unwrap();
    }
    let store = open(&path);
    assert_eq!(
        store.prepare_pruning(NOW, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
    let before = bytes(&path);
    assert!(upgrade::core(&path, Options::core(), |_| Ok(0)).is_err());
    assert_eq!(bytes(&path), before);
    make_unclean(&path);
    run(&path).unwrap();
    for file in [&path, &backup::path(&path)] {
        let rows = dump(file);
        assert_eq!(rows["session_message"], original["session_message"]);
        for name in [RequestTable::NAME, UsageAnalyticsRequestTable::NAME] {
            assert_eq!(rows[name][0].1[0] & 0x7f, 3);
        }
        for name in names {
            assert_eq!(rows[name].len(), original[name].len());
            for (_, value) in &rows[name] {
                assert!(
                    cell_shape(&common::unwrap_framed(value), 18, 11).is_some(),
                    "{name}"
                );
            }
        }
    }
    let after = bytes(&path);
    assert_eq!(
        upgrade::core(&path, Options::core(), |_| panic!("no repeat conversion")).unwrap(),
        Outcome::Current
    );
    assert_eq!(bytes(&path), after);
    let store = open(&path);
    req.cache_write_reported = Some(1);
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .get::<RequestTable>(&RequestTable::primary_key(&req))
            .unwrap(),
        Some(req.clone())
    );
    assert_eq!(facts(&store), [fact(req, "[]", "key")]);
    let mut second = request();
    second.id = s("prq_legacy");
    second.request = 2;
    store
        .submit(move |tx| RequestTable::insert(tx, &second))
        .unwrap()
        .wait()
        .unwrap();
    while !usage_cells::maintain(&store.client()).unwrap() {}
    while usage_cells::consume(&store.client())
        .unwrap()
        .position
        .behind()
        > 0
    {}
    let totals = usage_cells::session_totals(&store.snapshot().unwrap(), &s("ses_root")).unwrap();
    assert_eq!(totals.len(), 1);
    assert_eq!(totals[0].counts[0], 2);
    assert_eq!(&totals[0].counts[18..], &[1, 1]);
    assert_eq!(
        totals[0].amounts[11],
        ycoding_store::Decimal::from_i64(9_007_199_254_740_993)
    );
    store.shutdown().unwrap();
}

#[test]
fn usage_catalog_evolution_preserves_legacy_rows_indexes_history_and_absent_outcomes() {
    let directory = Directory::new();
    let path = directory.database();
    let previous = without(&[]);
    create(&path, previous);
    {
        let database = redb::Database::open(&path).unwrap();
        let write = database.begin_write().unwrap();
        {
            let mut table = write
                .open_table(TableDefinition::<&[u8], &[u8]>::new(
                    "session_provider_request",
                ))
                .unwrap();
            let row = request();
            let bytes = common::legacy_request(
                common::unwrap_framed(&resources::RequestTable::encode(&row).unwrap()),
                1,
            );
            table
                .insert(
                    resources::RequestTable::primary_key(&row).as_slice(),
                    bytes.as_slice(),
                )
                .unwrap();
        }
        write.commit().unwrap();
    }
    let before = dump(&path);
    assert_eq!(
        before[native::ProvenanceTable::NAME],
        vec![(
            vec![],
            native::ProvenanceTable::encode(&historical_receipt()).unwrap()
        )]
    );
    assert!(Store::open(&path, Options::core(), target()).is_err());
    assert_eq!(
        upgrade::core(&path, Options::core(), |_| Ok(u64::MAX)).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeUsage)
    );
    let after = dump(&path);
    for name in [
        "coordination_group",
        "coordination_member",
        "coordination_work_archive",
    ] {
        assert!(
            after[name].is_empty(),
            "{name} must not be reconstructed from historical events"
        );
    }
    for (name, rows) in &before {
        if common::removed(name) {
            assert!(!after.contains_key(name), "{name}");
            continue;
        }
        if name == "session" {
            let current = rows
                .iter()
                .map(|(key, value)| {
                    let mut current = common::unwrap_framed(value);
                    assert_eq!(current[0], 1);
                    current[0] = 2;
                    current.extend_from_slice(&[0]);
                    current.extend_from_slice(BOUND);
                    current.extend_from_slice(&[0]);
                    (key.clone(), current)
                })
                .collect::<Vec<_>>();
            let actual = after.get(name).map(|rows| {
                rows.iter()
                    .map(|(key, value)| (key.clone(), common::unwrap_framed(value)))
                    .collect::<Vec<_>>()
            });
            assert_eq!(actual, Some(current), "{name}");
        } else if name == "session_task" {
            let expected = task();
            assert_eq!(
                after.get(name),
                Some(&vec![(
                    session::TaskTable::primary_key(&expected),
                    session::TaskTable::encode(&expected).unwrap(),
                )]),
                "{name}"
            );
        } else if name != "storage_metadata" {
            assert_eq!(after.get(name), Some(rows), "{name}");
        }
    }
    assert_eq!(dump(&backup::upgrade_path(&path)), before);
    let store = Store::open(&path, Options::core(), target()).unwrap();
    let retained = store
        .snapshot()
        .unwrap()
        .get::<resources::RequestTable>(&resources::RequestTable::primary_key(&request()))
        .unwrap()
        .unwrap();
    assert!(retained.outcome.is_none());
    assert!(retained.usage_reported.is_none());
    assert!(retained.cache_write_reported.is_none());
    assert_eq!(retained.cost, Some(0.25));
    assert_eq!(
        store
            .snapshot()
            .unwrap()
            .get::<native::ProvenanceTable>(&[])
            .unwrap(),
        Some(historical_receipt())
    );
    store.shutdown().unwrap();
    assert_eq!(
        upgrade::core(&path, Options::core(), |_| panic!(
            "current catalog needs no copy"
        ))
        .unwrap(),
        Outcome::Current
    );
}

fn corrupt_last_session(path: &Path) {
    let database = redb::Database::open(path).unwrap();
    let write = database.begin_write().unwrap();
    {
        let mut table = write
            .open_table(TableDefinition::<&[u8], &[u8]>::new("session"))
            .unwrap();
        let (key, mut value) = {
            let (key, value) = table.last().unwrap().unwrap();
            (key.value().to_vec(), value.value().to_vec())
        };
        value.push(7);
        table.insert(key.as_slice(), value.as_slice()).unwrap();
    }
    write.commit().unwrap();
}

fn plenty(_: &Path) -> Result<u64, ycoding_store::Error> {
    Ok(u64::MAX)
}

fn run(path: &Path) -> Result<Outcome, ycoding_store::Error> {
    upgrade::core(path, Options::core(), plenty)
}

fn head_store(directory: &Directory) -> PathBuf {
    let path = directory.database();
    create(&path, before_analytics());
    to_predecessor_layout(&path);
    path
}

fn assert_preserved_except(before: &Dump, after: &Dump, rewritten: &[&str]) {
    for (name, rows) in before {
        if common::removed(name) {
            assert!(!after.contains_key(name), "{name}");
            continue;
        }
        if name == "storage_metadata" {
            for key in [
                "physical_format",
                "record_codec_version",
                "key_codec_version",
                "database_identity",
                "generation",
            ] {
                assert_eq!(
                    metadata_value(before, key),
                    metadata_value(after, key),
                    "{key}"
                );
            }
            continue;
        }
        if name == "session_task" {
            let expected = task();
            assert_eq!(
                &after[name],
                &vec![(
                    session::TaskTable::primary_key(&expected),
                    session::TaskTable::encode(&expected).unwrap(),
                )],
                "{name}"
            );
            continue;
        }
        if rewritten.contains(&name.as_str()) || name == "session" {
            let appended: &[u8] = if name == "session_provider_request" {
                &[0, 0, 0]
            } else if rewritten.contains(&name.as_str()) && name == "session" {
                &[0, 0]
            } else {
                &[0]
            };
            let current = rows
                .iter()
                .map(|(key, value)| {
                    let mut current = value.clone();
                    if name == "session_provider_request" {
                        assert_eq!(current[0], 1);
                        current[0] = 3;
                    }
                    current.extend_from_slice(appended);
                    if name == "session" {
                        assert_eq!(current[0], 1);
                        current[0] = 2;
                        current.extend_from_slice(BOUND);
                        current.extend_from_slice(&[0]);
                    }
                    (key.clone(), current)
                })
                .collect::<Vec<_>>();
            let actual = after[name]
                .iter()
                .map(|(key, value)| (key.clone(), common::unwrap_framed(value)))
                .collect::<Vec<_>>();
            assert_eq!(&actual, &current, "{name}");
            continue;
        }
        assert_eq!(&after[name], rows, "{name}");
    }
}

fn open(path: &Path) -> Store {
    Store::open(path, Options::core(), target()).unwrap()
}

#[test]
fn v5_usage_fact_backfill_resumes_without_changing_exact_request_totals() {
    let directory = Directory::new();
    let path = directory.database();
    let previous = Catalog::new(5, common::v5_tables(target().tables()).leak());
    let store = Store::initialize(&path, Options::core(), previous, identity()).unwrap();
    seed_project(&store);
    const REQUESTS: usize = 3 * (BATCH_SIZE + 1);
    store
        .submit(|tx| session::SessionTable::insert(tx, &session_row("ses_root", None)))
        .unwrap()
        .wait()
        .unwrap();
    for start in (0..REQUESTS).step_by(BATCH_SIZE) {
        store
            .submit(move |tx| {
                for index in start..(start + BATCH_SIZE).min(REQUESTS) {
                    let mut row = request();
                    row.id = s(&format!("prq_{index:05}"));
                    row.request = (index + 1) as i64;
                    row.cost = match index % 3 {
                        0 => Some(0.25),
                        1 => Some(0.0),
                        _ => None,
                    };
                    resources::RequestTable::insert(tx, &row)?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    }
    store.shutdown().unwrap();

    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeUsageFacts)
    );
    let store = open(&path);
    assert!(facts::backfilling(&store.snapshot().unwrap()).unwrap());
    assert_eq!(
        facts::seed_batch(&store.client()).unwrap(),
        Maintenance::Pending
    );
    assert_eq!(
        facts::seed_batch(&store.client()).unwrap(),
        Maintenance::Pending
    );
    let prefix = facts::page(&store.snapshot().unwrap(), 0, REQUESTS).unwrap();
    assert_eq!(prefix.len(), BATCH_SIZE);
    store.shutdown().unwrap();

    assert_eq!(run(&path).unwrap(), Outcome::Current);
    let store = open(&path);
    for _ in 0..16 {
        if facts::seed_batch(&store.client()).unwrap() == Maintenance::Complete {
            break;
        }
    }
    let snapshot = store.snapshot().unwrap();
    assert!(!facts::backfilling(&snapshot).unwrap());
    let facts = facts::page(&snapshot, 0, REQUESTS + 3).unwrap();
    assert_eq!(&facts[..BATCH_SIZE], &prefix);
    assert_eq!(facts.len(), REQUESTS + 2);
    assert!(
        facts
            .iter()
            .map(|fact| fact.sequence)
            .eq(1..=(REQUESTS + 2) as i64)
    );
    let mut seen = BTreeSet::new();
    let mut costs = [0; 3];
    let mut total = 0.0;
    for fact in facts
        .iter()
        .filter(|fact| fact.kind.as_str() == Some(resources::RequestTable::NAME))
    {
        assert!(seen.insert(&fact.identity));
        let row = snapshot
            .get::<resources::RequestTable>(&fact.identity)
            .unwrap()
            .unwrap();
        match row.cost {
            Some(0.25) => {
                costs[0] += 1;
                total += 0.25;
            }
            Some(0.0) => costs[1] += 1,
            None => costs[2] += 1,
            other => panic!("unexpected recorded cost: {other:?}"),
        }
    }
    assert_eq!(costs, [BATCH_SIZE + 1; 3]);
    assert_eq!(total, (BATCH_SIZE + 1) as f64 / 4.0);
    assert_eq!(seen.len(), REQUESTS);
}

#[test]
fn a_current_store_is_reported_current_without_any_write_or_copy() {
    let directory = Directory::new();
    let path = directory.database();
    create(&path, target());
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(!backup::upgrade_path(&path).exists());
}

#[test]
fn a_sealed_current_pruning_backup_allows_startup_without_any_write_or_copy() {
    let directory = Directory::new();
    let path = directory.database();
    create(&path, target());
    let store = open(&path);
    assert_eq!(
        store.prepare_pruning(NOW, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
    let before = bytes(&path);

    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(bytes(&path), before);
}

fn interrupted_first_prune_backup(path: &Path) -> Store {
    interrupted_first_prune_backup_in(path, target())
}

fn interrupted_first_prune_backup_in(path: &Path, catalog: Catalog) -> Store {
    let store = Store::initialize(path, Options::core(), catalog, identity()).unwrap();
    store
        .submit(|tx| tx.put::<session::SessionTable>(&session_row("ses_root", None)))
        .unwrap()
        .wait()
        .unwrap();
    let marker = backup::marker(path);
    assert!(matches!(
        store
            .prepare_pruning(NOW, |_| {
                std::fs::create_dir(&marker)?;
                Ok(u64::MAX)
            })
            .unwrap(),
        backup::Status::Blocked { .. }
    ));
    assert!(backup::path(path).is_file());
    std::fs::remove_dir(marker).unwrap();
    store
}

fn transcript_predecessor(version: u64) -> Catalog {
    Catalog::new(
        version,
        Box::leak(
            v10_tables()
                .filter(|table| {
                    !table.name.starts_with("session_diagnostic_")
                        && !matches!(
                            table.name,
                            "session_collection_page"
                                | "session_collection_overflow"
                                | "session_attachment_reference"
                                | "model_incident_rollup"
                                | "model_incident_bucket"
                                | "model_incident_point"
                                | "model_incident_guidance_request"
                        )
                        && (version == 8 || !table.name.starts_with("session_transcript_"))
                })
                .map(upgrade::before_read_projections)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
    )
}

fn versioned_copy(path: &Path, version: u64) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".pre-upgrade-v{version}-backup"));
    name.into()
}

#[test]
fn diagnostic_migration_refuses_unsealed_v8_backup_missing_later_commits() {
    let directory = Directory::new();
    let path = directory.database();
    let store = interrupted_first_prune_backup_in(&path, transcript_predecessor(8));
    store
        .submit(|tx| tx.put::<session::SessionTable>(&session_row("ses_later", None)))
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();
    let before = bytes(&path);
    assert!(
        run(&path).is_err(),
        "unsealed predecessor backup certified despite later commits"
    );
    assert_eq!(bytes(&path), before);
    assert!(!versioned_copy(&path, target().version).exists());
    assert!(!versioned_copy(&backup::path(&path), target().version).exists());
}

#[test]
fn diagnostic_migration_accepts_exact_unsealed_v8_backup() {
    let directory = Directory::new();
    let path = directory.database();
    interrupted_first_prune_backup_in(&path, transcript_predecessor(8))
        .shutdown()
        .unwrap();
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::ActiveTranscript)
    );
    assert_eq!(dump(&backup::path(&path)), dump(&path));
    assert_eq!(run(&path).unwrap(), Outcome::Current);
}

fn interrupted_v8_backup(path: &Path) -> PathBuf {
    let store =
        Store::initialize(path, Options::core(), transcript_predecessor(7), identity()).unwrap();
    store
        .submit(|tx| tx.put::<session::SessionTable>(&session_row("ses_root", None)))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        store.prepare_pruning(NOW, plenty).unwrap(),
        backup::Status::Ready
    );
    store
        .submit(|tx| tx.put::<session::SessionTable>(&session_row("ses_later", None)))
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();
    let backup = backup::path(path);
    let proof = versioned_copy(&backup, 8);
    std::fs::rename(&backup, &proof).unwrap();
    let staged = Directory::new();
    let converted = Store::initialize(
        staged.database(),
        Options::core(),
        transcript_predecessor(8),
        identity(),
    )
    .unwrap();
    converted
        .submit(|tx| {
            tx.put::<session::SessionTable>(&session_row("ses_root", None))?;
            tx.put::<session::TranscriptRebuildTable>(&session::TranscriptRebuild {
                message_after: None,
                session_after: None,
                messages_done: 0,
            })
        })
        .unwrap()
        .wait()
        .unwrap();
    converted.shutdown().unwrap();
    place(&staged.database(), &backup);
    let old = dump(&proof);
    let new = dump(&backup);
    for (name, rows) in old {
        if name != "storage_metadata" {
            assert_eq!(rows, new[&name], "{name}");
        }
    }
    proof
}

#[test]
fn diagnostic_migration_recovers_unclean_v8_pruning_backup_from_v7_proof() {
    let directory = Directory::new();
    let path = directory.database();
    let proof = interrupted_v8_backup(&path);
    let original = std::fs::read(&proof).unwrap();
    let backup = backup::path(&path);
    make_unclean(&backup);
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::ProviderQuota)
    );
    assert_eq!(dump(&backup)["session"].len(), 1);
    assert_eq!(dump(&path)["session"].len(), 2);
    assert_eq!(std::fs::read(proof).unwrap(), original);
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    let store = open(&path);
    assert_eq!(
        store.prepare_pruning(NOW + 1, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
}

#[test]
fn diagnostic_migration_rejects_mismatched_v8_proof_without_replacing_originals() {
    let directory = Directory::new();
    let path = directory.database();
    let proof = interrupted_v8_backup(&path);
    place(&path, &proof);
    std::fs::remove_file(backup::marker(&path)).unwrap();
    let before = bytes(&path);
    let original = std::fs::read(&proof).unwrap();
    assert!(
        run(&path).is_err(),
        "mismatched v7 source rows accepted as v8 migration proof"
    );
    assert_eq!(bytes(&path), before);
    assert_eq!(std::fs::read(proof).unwrap(), original);
}

#[test]
fn startup_completes_an_interrupted_first_pruning_backup_without_replacing_either_database() {
    let directory = Directory::new();
    let path = directory.database();
    interrupted_first_prune_backup(&path).shutdown().unwrap();
    let mut expected = bytes(&path);
    assert!(expected[0].is_some() && expected[1].is_some());
    assert_eq!(expected[2..], [None, None, None]);

    assert_eq!(
        upgrade::core(&path, Options::core(), |_| panic!("no new backup needed")).unwrap(),
        Outcome::Current
    );
    expected[2] = Some(std::fs::read(backup::marker(&path)).unwrap());
    assert_eq!(bytes(&path), expected);
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(bytes(&path), expected);
}

#[test]
fn startup_refuses_to_seal_a_first_pruning_backup_after_the_canonical_snapshot_has_changed() {
    let directory = Directory::new();
    let path = directory.database();
    let store = interrupted_first_prune_backup(&path);
    store
        .submit(|tx| tx.put::<session::SessionTable>(&session_row("ses_later", None)))
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();
    let before = bytes(&path);

    assert!(run(&path).is_err());
    assert_eq!(bytes(&path), before);
}

#[test]
fn pruning_retry_seals_a_backup_when_the_store_rows_still_match() {
    let directory = Directory::new();
    let path = directory.database();
    let store = interrupted_first_prune_backup(&path);
    let backup_before = std::fs::read(backup::path(&path)).unwrap();

    assert_eq!(
        store
            .prepare_pruning(NOW + 1, |_| panic!("retry must use the existing backup"))
            .unwrap(),
        backup::Status::Ready
    );
    assert_eq!(std::fs::read(backup::path(&path)).unwrap(), backup_before);
    assert!(backup::marker(&path).is_file());
    store.shutdown().unwrap();
}

#[test]
fn pruning_retry_refuses_to_seal_a_backup_that_misses_later_commits() {
    let directory = Directory::new();
    let path = directory.database();
    let store = interrupted_first_prune_backup(&path);
    store
        .submit(|tx| tx.put::<session::SessionTable>(&session_row("ses_later", None)))
        .unwrap()
        .wait()
        .unwrap();
    let backup_before = std::fs::read(backup::path(&path)).unwrap();

    assert!(matches!(
        store
            .prepare_pruning(NOW + 1, |_| panic!("retry must use the existing backup"))
            .unwrap(),
        backup::Status::Blocked { .. }
    ));
    assert_eq!(std::fs::read(backup::path(&path)).unwrap(), backup_before);
    assert!(!backup::marker(&path).exists());
    store.shutdown().unwrap();
}

#[test]
fn startup_preserves_a_foreign_first_pruning_marker_even_when_both_databases_match() {
    let directory = Directory::new();
    let path = directory.database();
    interrupted_first_prune_backup(&path).shutdown().unwrap();
    std::fs::write(backup::marker(&path), b"foreign completion").unwrap();
    let before = bytes(&path);

    assert!(run(&path).is_err());
    assert_eq!(bytes(&path), before);
}

#[test]
fn three_starts_preserve_the_first_pruning_backup_and_marker() {
    let directory = Directory::new();
    let path = directory.database();
    let store = Store::initialize(&path, Options::core(), target(), identity()).unwrap();
    store
        .submit(|tx| tx.put::<session::SessionTable>(&session_row("ses_root", None)))
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();

    let backup = backup::path(&path);
    let marker = backup::marker(&path);
    assert!(!backup.exists() && !marker.exists());
    let start = || {
        assert_eq!(run(&path).unwrap(), Outcome::Current);
        let store = open(&path);
        let status = store.prepare_pruning(NOW, plenty).unwrap();
        store.shutdown().unwrap();
        status
    };
    assert_eq!(start(), backup::Status::Ready);
    let sealed = std::fs::read(&backup).unwrap();
    let completion = std::fs::read(&marker).unwrap();
    let second = start();
    let after_second = std::fs::read(&backup).unwrap();
    assert_eq!(start(), backup::Status::Ready);
    assert_eq!(second, backup::Status::Ready);
    assert!(sealed == after_second && std::fs::read(&backup).unwrap() == sealed);
    assert_eq!(std::fs::read(&marker).unwrap(), completion);

    std::fs::OpenOptions::new()
        .write(true)
        .open(&backup)
        .unwrap()
        .set_len(0)
        .unwrap();
    assert!(run(&path).is_err());
    assert_eq!(std::fs::metadata(backup).unwrap().len(), 0);
    assert_eq!(std::fs::read(marker).unwrap(), completion);
}

#[cfg(unix)]
#[test]
fn startup_reclaims_abandoned_recovery_stage_and_keeps_committed_rows() {
    use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
    use std::time::{Duration, SystemTime};

    let directory = Directory::new();
    let path = directory.database();
    let store = Store::initialize(&path, Options::core(), target(), identity()).unwrap();
    seed(&store);
    assert_eq!(
        store.prepare_pruning(NOW, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
    let rows_before = dump(&path);
    let backup = backup::path(&path);
    let marker = backup::marker(&path);
    let backup_before = fs::read(&backup).unwrap();
    let marker_before = fs::read(&marker).unwrap();

    let old = SystemTime::now() - Duration::from_secs(8 * 86_400);
    let stage = |name: &str, marker: bool, bytes: &[u8]| {
        let stage = directory.0.join(name);
        DirBuilder::new().mode(0o700).create(&stage).unwrap();
        let put = |name, bytes| {
            let file = stage.join(name);
            fs::write(&file, bytes).unwrap();
            fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
            File::open(&file).unwrap().set_modified(old).unwrap();
            file
        };
        if marker {
            put(".owned", b"ycoding-redb-recovery\x01".as_slice());
        }
        let file = put("recovered.redb", bytes);
        File::open(&stage).unwrap().set_modified(old).unwrap();
        file
    };
    let legacy = stage("ycoding.redb.tmp-101-3", false, b"unmarked legacy stage");
    let foreign = stage("ycoding.redb.tmp-foreign-1", true, b"unowned lookalike");
    let linked = stage("ycoding.redb.tmp-101-2", true, b"retained hard link");
    fs::hard_link(&linked, directory.0.join("other-db")).unwrap();
    let recovered = stage("ycoding.redb.tmp-101-4", true, &vec![0x71; 8 * 1024 * 1024]);
    let before = fs::metadata(&recovered).unwrap();
    let lease = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(directory.0.join("ycoding.redb.storage-recovery.lock"))
        .unwrap();
    lease.lock().unwrap();
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(fs::metadata(&recovered).unwrap().len(), before.len());
    assert!(
        dump(&path) == rows_before,
        "canonical rows changed while the recovery lease was held"
    );
    let writer = open(&path);
    writer
        .submit(|tx| {
            resources::KvTable::insert(
                tx,
                &resources::Kv {
                    key: s("during-recovery-lease"),
                    value: Document::new(json("true")).unwrap(),
                    time_created: 2,
                    time_updated: 2,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    writer.shutdown().unwrap();
    let expected = dump(&path);
    symlink(
        foreign.parent().unwrap(),
        directory.0.join("ycoding.redb.tmp-101-1"),
    )
    .unwrap();
    drop(lease);

    assert_eq!(run(&path).unwrap(), Outcome::Current);
    let remaining = fs::metadata(&recovered).map_or(0, |meta| meta.len());
    assert_eq!(
        remaining,
        0,
        "startup retained {remaining} of {} staged bytes",
        before.len()
    );
    assert!(!recovered.parent().unwrap().exists());
    eprintln!(
        "reclaimed_apparent={} reclaimed_allocated={}",
        before.len(),
        before.blocks() * 512
    );
    assert_eq!(fs::read(legacy).unwrap(), b"unmarked legacy stage");
    assert_eq!(fs::read(foreign).unwrap(), b"unowned lookalike");
    assert_eq!(fs::read(linked).unwrap(), b"retained hard link");
    assert!(
        fs::symlink_metadata(directory.0.join("ycoding.redb.tmp-101-1"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert!(
        dump(&path) == expected,
        "canonical rows changed after restart"
    );
    assert!(
        fs::read(&backup).unwrap() == backup_before,
        "pruning backup changed"
    );
    assert!(
        fs::read(&marker).unwrap() == marker_before,
        "pruning marker changed"
    );
}

#[test]
fn an_unclean_store_recovers_committed_rows_at_startup() {
    let directory = Directory::new();
    let path = directory.database();
    Store::initialize(&path, Options::core(), target(), identity())
        .unwrap()
        .shutdown()
        .unwrap();
    let status = child_output::status(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "seed_unclean_store", "--ignored"])
            .env("YCODING_UNCLEAN_STORE", &path),
        None,
    )
    .unwrap();
    assert_eq!(status.code(), Some(17));
    assert!(matches!(
        redb::ReadOnlyDatabase::open(&path),
        Err(redb::DatabaseError::RepairAborted)
    ));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    assert_eq!(run(&path).unwrap(), Outcome::Current);
    drop(redb::ReadOnlyDatabase::open(&path).unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let store = open(&path);
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<session::SessionTable>(&tuple_key(&[KeyPart::String(&s("ses_root"))]))
            .unwrap()
            .is_some()
    );
    store.shutdown().unwrap();
    assert!(!backup::upgrade_path(&path).exists());
    assert_eq!(run(&path).unwrap(), Outcome::Current);
}

#[cfg(unix)]
#[test]
fn an_unclean_store_recovers_when_an_abandoned_stage_fills_the_budget() {
    use std::fs::{self, DirBuilder, File, OpenOptions};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::time::{Duration, SystemTime};

    let directory = Directory::new();
    let path = directory.database();
    Store::initialize(&path, Options::core(), target(), identity())
        .unwrap()
        .shutdown()
        .unwrap();
    let status = child_output::status(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "seed_unclean_store", "--ignored"])
            .env("YCODING_UNCLEAN_STORE", &path),
        None,
    )
    .unwrap();
    assert_eq!(status.code(), Some(17));
    assert!(matches!(
        redb::ReadOnlyDatabase::open(&path),
        Err(redb::DatabaseError::RepairAborted)
    ));

    let stage = directory.0.join("ycoding.redb.tmp-101-1");
    DirBuilder::new().mode(0o700).create(&stage).unwrap();
    let create = |name| {
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(stage.join(name))
            .unwrap()
    };
    let mut marker = create(".owned");
    std::io::Write::write_all(&mut marker, b"ycoding-redb-recovery\x01").unwrap();
    let recovered = create("recovered.redb");
    recovered.set_len(64 * 1024 * 1024 * 1024).unwrap();
    assert!(recovered.metadata().unwrap().blocks() * 512 < 1024 * 1024);
    let old = SystemTime::now() - Duration::from_secs(8 * 86_400);
    marker.set_modified(old).unwrap();
    recovered.set_modified(old).unwrap();
    File::open(&stage).unwrap().set_modified(old).unwrap();
    drop((marker, recovered));

    assert_eq!(run(&path).unwrap(), Outcome::Current);

    assert!(!fs::exists(stage).unwrap());
    let store = open(&path);
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<session::SessionTable>(&tuple_key(&[KeyPart::String(&s("ses_root"))]))
            .unwrap()
            .is_some()
    );
    store.shutdown().unwrap();
    assert!(!backup::upgrade_path(&path).exists());
}

#[test]
fn an_unclean_store_is_not_replaced_if_its_sealed_backup_fails_validation() {
    let directory = Directory::new();
    let path = directory.database();
    let store = Store::initialize(&path, Options::core(), target(), identity()).unwrap();
    assert_eq!(
        store.prepare_pruning(NOW, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
    let status = child_output::status(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "seed_unclean_store", "--ignored"])
            .env("YCODING_UNCLEAN_STORE", &path),
        None,
    )
    .unwrap();
    assert_eq!(status.code(), Some(17));
    assert!(matches!(
        redb::ReadOnlyDatabase::open(&path),
        Err(redb::DatabaseError::RepairAborted)
    ));

    let backup = backup::path(&path);
    let marker = backup::marker(&path);
    let corrupt = vec![
        0;
        std::fs::metadata(&backup)
            .unwrap()
            .len()
            .try_into()
            .unwrap()
    ];
    std::fs::remove_file(&backup).unwrap();
    std::fs::write(&backup, corrupt).unwrap();
    let files = [path.clone(), backup, marker];
    let before = files.each_ref().map(|file| std::fs::read(file).unwrap());
    assert!(run(&path).is_err());
    assert_eq!(
        files.each_ref().map(|file| std::fs::read(file).unwrap()),
        before
    );
    let lock = directory.0.join("ycoding.redb.storage-budget.lock");
    let metadata = std::fs::symlink_metadata(&lock).unwrap();
    assert!(metadata.is_file());
    assert_eq!(metadata.len(), 0);
    let remaining = std::fs::read_dir(&directory.0)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|file| file != &lock)
        .filter(|file| {
            !cfg!(unix) || file.file_name().unwrap() != "ycoding.redb.storage-recovery.lock"
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(remaining, files.into_iter().collect());
}

#[test]
#[ignore = "subprocess-only abrupt-exit fixture"]
fn seed_unclean_store() {
    let path = PathBuf::from(std::env::var_os("YCODING_UNCLEAN_STORE").unwrap());
    let store = open(&path);
    seed(&store);
    store.shutdown().unwrap();
    let database = redb::Database::open(&path).unwrap();
    database.begin_write().unwrap().commit().unwrap();
    std::process::exit(17);
}

#[test]
#[ignore = "subprocess-only abrupt-exit fixture"]
fn leave_unclean_store() {
    let path = PathBuf::from(std::env::var_os("YCODING_UNCLEAN_STORE").unwrap());
    let database = redb::Database::open(&path).unwrap();
    database.begin_write().unwrap().commit().unwrap();
    std::process::exit(17);
}

fn make_unclean(path: &Path) {
    let status = child_output::status(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "leave_unclean_store", "--ignored"])
            .env("YCODING_UNCLEAN_STORE", path),
        None,
    )
    .unwrap();
    assert_eq!(status.code(), Some(17));
    assert!(matches!(
        redb::ReadOnlyDatabase::open(path),
        Err(redb::DatabaseError::RepairAborted)
    ));
}

fn damage_last_usage_sample(path: &Path) {
    let database = redb::Database::open(path).unwrap();
    let write = database.begin_write().unwrap();
    {
        let mut table = write
            .open_table(TableDefinition::<&[u8], &[u8]>::new(
                usage_cells::SampleTable::NAME,
            ))
            .unwrap();
        let (key, value) = table
            .last()
            .unwrap()
            .map(|(k, v)| (k.value().to_vec(), v.value().to_vec()))
            .unwrap();
        let mut value = common::unwrap_framed(&value);
        let n = value.len();
        value[n - 8..].fill(0);
        assert!(usage_cells::SampleTable::decode(&value).is_err());
        table.insert(key.as_slice(), value.as_slice()).unwrap();
    }
    write.commit().unwrap();
}

#[test]
fn an_unclean_usage_facts_store_recovers_via_the_current_layout_fast_path() {
    let directory = Directory::new();
    let path = directory.database();
    let store = Store::initialize(&path, Options::core(), target(), identity()).unwrap();
    seed(&store);
    let mut usage_request = fact(request(), "[]", "key");
    usage_request.timing = Some(
        Document::new(json(
            r#"{"generatedTokens":77,"generationDurationNs":1000000000,"firstOutputMs":12,"totalMs":1012}"#,
        ))
        .unwrap(),
    );
    store
        .submit(move |tx| resources::UsageAnalyticsRequestTable::insert(tx, &usage_request))
        .unwrap()
        .wait()
        .unwrap();
    while usage_cells::consume(&store.client())
        .unwrap()
        .position
        .behind()
        > 0
    {}
    while !usage_cells::maintain(&store.client()).unwrap() {}
    assert!(usage_cells::ready(&store.snapshot().unwrap()).unwrap());
    let expected_cells = store
        .snapshot()
        .unwrap()
        .scan::<usage_cells::CellTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap();
    let expected_leaves = store
        .snapshot()
        .unwrap()
        .scan::<usage_cells::LeafTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap();
    let expected_samples = store
        .snapshot()
        .unwrap()
        .scan::<usage_cells::SampleTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap();
    assert!(!expected_cells.is_empty());
    assert!(!expected_leaves.is_empty());
    assert!(!expected_samples.is_empty());
    assert_eq!(
        store.prepare_pruning(NOW, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();

    make_unclean(&path);
    assert_eq!(
        upgrade::core(&path, Options::core(), |_| panic!(
            "current recovery needs no backup"
        ))
        .unwrap(),
        Outcome::Current
    );
    drop(redb::ReadOnlyDatabase::open(&path).unwrap());
    let store = open(&path);
    let snapshot = store.snapshot().unwrap();
    assert!(!usage_cells::ready(&snapshot).unwrap());
    assert_eq!(
        snapshot
            .scan::<usage_cells::CellTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap(),
        expected_cells
    );
    assert_eq!(
        snapshot
            .scan::<usage_cells::LeafTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap(),
        expected_leaves
    );
    assert_eq!(
        snapshot
            .scan::<usage_cells::SampleTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap(),
        expected_samples
    );
    assert!(
        snapshot
            .get::<session::SessionTable>(&tuple_key(&[KeyPart::String(&s("ses_root"))]))
            .unwrap()
            .is_some()
    );
    drop(snapshot);
    while !usage_cells::maintain(&store.client()).unwrap() {}
    assert!(usage_cells::ready(&store.snapshot().unwrap()).unwrap());
    store.shutdown().unwrap();

    let backup_file = backup::path(&path);
    damage_last_usage_sample(&backup_file);
    let mut marker = std::fs::read(backup::marker(&path)).unwrap();
    let tail = marker.len() - 8;
    marker[tail..].copy_from_slice(&std::fs::metadata(&backup_file).unwrap().len().to_be_bytes());
    std::fs::write(backup::marker(&path), &marker).unwrap();
    damage_last_usage_sample(&path);
    make_unclean(&path);

    assert_eq!(
        upgrade::core(&path, Options::core(), |_| panic!(
            "current recovery must use the layout fast path"
        ))
        .unwrap(),
        Outcome::Current
    );
    let store = open(&path);
    let client = store.client();
    assert!(!usage_cells::ready(&client.snapshot().unwrap()).unwrap());
    for _ in 0..1000 {
        usage_cells::consume(&client).unwrap();
        if usage_cells::maintain(&client).unwrap()
            && usage_cells::position(&client.snapshot().unwrap())
                .unwrap()
                .behind()
                == 0
        {
            break;
        }
    }
    let snapshot = client.snapshot().unwrap();
    assert!(usage_cells::ready(&snapshot).unwrap());
    assert_eq!(
        snapshot
            .scan::<usage_cells::CellTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap(),
        expected_cells
    );
    assert_eq!(
        snapshot
            .scan::<usage_cells::SampleTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap(),
        expected_samples
    );
    drop(snapshot);
    assert!(matches!(
        store
            .prepare_pruning(NOW + 1, |_| panic!("must not replace sealed backup"))
            .unwrap(),
        backup::Status::Blocked {
            notice: Some(message)
        } if message.contains("invalid prepared Usage histogram")
    ));
    store.shutdown().unwrap();

    make_unclean(&path);
    let corrupt = vec![0; std::fs::metadata(&backup_file).unwrap().len() as usize];
    std::fs::remove_file(&backup_file).unwrap();
    std::fs::write(&backup_file, corrupt).unwrap();
    let main_before = std::fs::read(&path).unwrap();
    assert!(run(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), main_before);
    assert!(matches!(
        redb::ReadOnlyDatabase::open(&path),
        Err(redb::DatabaseError::RepairAborted)
    ));
}

#[test]
fn killed_writer_reopens_without_repair_or_uncommitted_rows() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    let directory = Directory::new();
    let path = directory.database();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "hold_uncommitted_write",
            "--ignored",
            "--nocapture",
        ])
        .env("YCODING_UNCOMMITTED_STORE", &path)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    std::thread::scope(|scope| {
        let (ready, writing) = mpsc::sync_channel(1);
        scope.spawn(move || {
            let reached = BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .any(|line| line == "UNCOMMITTED-WRITE");
            ready.send(reached).unwrap();
        });
        let reached = writing.recv_timeout(Duration::from_secs(30));
        let killed = child.kill();
        assert!(!child.wait().unwrap().success());
        assert!(reached.unwrap());
        killed.unwrap();
    });

    let probe = directory.0.join("reopen-probe.redb");
    std::fs::copy(&path, &probe).unwrap();
    drop(
        redb::Database::builder()
            .set_repair_callback(redb::RepairSession::abort)
            .open(probe)
            .expect("reopen without full allocator repair"),
    );
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    let store = open(&path);
    let snapshot = store.snapshot().unwrap();
    for (id, exists) in [("ses_root", true), ("ses_uncommitted", false)] {
        let key = tuple_key(&[KeyPart::String(&s(id))]);
        assert_eq!(
            snapshot
                .get::<session::SessionTable>(&key)
                .unwrap()
                .is_some(),
            exists
        );
    }
    drop(snapshot);
    store.shutdown().unwrap();
}

#[test]
#[ignore = "subprocess-only fixture killed during a write"]
fn hold_uncommitted_write() {
    use std::io::Write;

    let path = PathBuf::from(std::env::var_os("YCODING_UNCOMMITTED_STORE").unwrap());
    let store = Store::initialize(&path, Options::core(), target(), identity()).unwrap();
    seed(&store);
    store
        .submit::<(), _>(|tx| {
            session::SessionTable::insert(tx, &session_row("ses_uncommitted", None))?;
            println!("UNCOMMITTED-WRITE");
            std::io::stdout().flush().unwrap();
            loop {
                std::thread::park();
            }
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[test]
fn the_analytics_predecessor_gains_only_the_incident_and_events_tables() {
    let directory = Directory::new();
    let path = directory.database();
    create(&path, before_incidents());
    let before = dump(&path);
    assert!(Store::open(&path, Options::core(), target()).is_err());
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeIncidents)
    );
    let after = dump(&path);
    assert_preserved_except(&before, &after, &[]);
    let added = after
        .keys()
        .filter(|name| !before.contains_key(*name))
        .map(String::as_str)
        .collect::<Vec<_>>();
    let mut expected = ADDED_BEFORE_ANALYTICS[2..].to_vec();
    expected.extend(added_since_usage());
    expected.sort();
    assert_eq!(added, expected);
    for name in &added {
        let cursor = matches!(
            *name,
            "usage_fact_backfill"
                | "session_transcript_rebuild"
                | "session_diagnostic_message"
                | "session_diagnostic_request"
                | "session_diagnostic_request_step_idx"
        );
        assert_eq!(after[*name].len(), usize::from(cursor), "{name}");
    }
    let store = open(&path);
    assert_eq!(store.metadata(), &identity());
    store.shutdown().unwrap();
    let copy = Store::open(
        backup::upgrade_path(&path),
        Options::core(),
        before_incidents(),
    )
    .unwrap();
    assert_eq!(copy.metadata(), &identity());
    copy.shutdown().unwrap();
    assert_eq!(dump(&backup::upgrade_path(&path)), before);
}

#[test]
fn the_head_predecessor_rewrites_four_layouts_and_preserves_every_other_row() {
    let directory = Directory::new();
    let path = head_store(&directory);
    let before = dump(&path);
    assert!(Store::open(&path, Options::core(), target()).is_err());
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeAnalytics)
    );
    let after = dump(&path);
    assert_preserved_except(&before, &after, &REWRITTEN);
    let mut added = after
        .keys()
        .filter(|name| !before.contains_key(*name))
        .map(String::as_str)
        .collect::<Vec<_>>();
    added.sort();
    let mut expected = ADDED_BEFORE_ANALYTICS.to_vec();
    expected.extend(added_since_usage());
    expected.sort();
    assert_eq!(added, expected);
    for name in &added {
        let facts = name.starts_with("usage_analytics_request")
            || matches!(
                *name,
                "usage_fact_backfill"
                    | "session_transcript_rebuild"
                    | "session_diagnostic_message"
                    | "session_diagnostic_request"
                    | "session_diagnostic_request_step_idx"
            );
        assert_eq!(after[*name].len(), usize::from(facts), "{name}");
    }

    let store = open(&path);
    assert_eq!(store.metadata(), &identity());
    let snapshot = store.snapshot().unwrap();
    let rows = snapshot
        .scan::<session::SessionTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap();
    let mut expected = sessions();
    expected.sort_by(|left, right| left.id.cmp(&right.id));
    assert_eq!(rows, expected);
    assert_eq!(
        snapshot
            .scan::<session::TaskTable>(Bound::Unbounded, Bound::Unbounded, 10)
            .unwrap(),
        [task()]
    );
    assert_eq!(
        snapshot
            .scan::<session::JobTable>(Bound::Unbounded, Bound::Unbounded, 10)
            .unwrap(),
        [job()]
    );
    assert_eq!(
        snapshot
            .scan::<resources::RequestTable>(Bound::Unbounded, Bound::Unbounded, 10)
            .unwrap(),
        [request()]
    );
    assert_eq!(
        snapshot
            .index::<session::SessionTable>(
                "session_parent_idx",
                &tuple_key(&[KeyPart::String(&s("ses_root"))]),
                None,
                10,
            )
            .unwrap(),
        [session_row("ses_child", Some("ses_root"))]
    );
    assert_eq!(
        snapshot
            .index::<resources::RequestTable>(
                "session_provider_request_session_request_idx",
                &tuple_key(&[KeyPart::String(&s("ses_root")), KeyPart::I64(1)]),
                None,
                10,
            )
            .unwrap(),
        [request()]
    );
    drop(snapshot);
    store
        .submit(|tx| {
            model_incident::GuidanceClearTable::put(
                tx,
                &model_incident::GuidanceClear {
                    provider_id: s("openai"),
                    model_id: s("gpt"),
                    cleared_at: NOW,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();
    assert_eq!(dump(&backup::upgrade_path(&path)), before);
}

#[test]
fn a_repeated_upgrade_is_current_and_reopens_without_writes() {
    let directory = Directory::new();
    let path = head_store(&directory);
    run(&path).unwrap();
    let copy = std::fs::read(backup::upgrade_path(&path)).unwrap();
    open(&path).shutdown().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(std::fs::read(backup::upgrade_path(&path)).unwrap(), copy);
    open(&path).shutdown().unwrap();
}

#[test]
fn unknown_catalogs_are_refused_without_writes_or_copies() {
    const FOREIGN: &[TableDeclaration] = &[TableDeclaration {
        name: "foreign",
        indexes: &[],
    }];
    let extended = {
        let tables = before_incidents()
            .tables()
            .iter()
            .copied()
            .chain(FOREIGN.iter().copied())
            .collect::<Vec<_>>();
        Catalog::new(1, Box::leak(tables.into_boxed_slice()))
    };
    for catalog in [
        extended,
        without(&["model_incident", "model_guidance_clear", "session_usage"]),
        without(&["model_guidance_clear"]),
    ] {
        let directory = Directory::new();
        let path = directory.database();
        Store::initialize(&path, Options::core(), catalog, identity())
            .unwrap()
            .shutdown()
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(run(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(!backup::upgrade_path(&path).exists());
    }
}

#[test]
fn a_failure_while_rewriting_rows_leaves_the_original_store_intact() {
    let directory = Directory::new();
    let path = head_store(&directory);
    corrupt_last_session(&path);
    let before = dump(&path);
    assert!(run(&path).is_err());
    assert_eq!(dump(&path), before);
    assert!(Store::open(&path, Options::core(), target()).is_err());
    Store::open(&path, Options::core(), before_analytics())
        .unwrap()
        .shutdown()
        .unwrap();
    assert!(run(&path).is_err());
    assert_eq!(dump(&path), before);
    assert_eq!(dump(&backup::upgrade_path(&path)), before);
}

#[test]
fn insufficient_space_for_the_pre_upgrade_copy_refuses_before_any_write() {
    let directory = Directory::new();
    let path = head_store(&directory);
    let before = dump(&path);
    let result = upgrade::core(&path, Options::core(), |_| Ok(0));
    assert!(matches!(
        result,
        Err(ycoding_store::Error::Domain {
            kind: "backup_space",
            ..
        })
    ));
    assert_eq!(dump(&path), before);
    assert!(!backup::upgrade_path(&path).exists());
}

#[test]
fn an_unverifiable_existing_pre_upgrade_copy_is_kept_and_refuses_the_upgrade() {
    let directory = Directory::new();
    let path = head_store(&directory);
    let before = dump(&path);
    std::fs::write(backup::upgrade_path(&path), b"not a database").unwrap();
    assert!(run(&path).is_err());
    assert_eq!(dump(&path), before);
    assert_eq!(
        std::fs::read(backup::upgrade_path(&path)).unwrap(),
        b"not a database"
    );
}

fn with_pre_prune_backup(path: &Path) {
    let predecessor = Store::open(path, Options::core(), before_analytics()).unwrap();
    assert_eq!(
        predecessor.prepare_pruning(NOW, plenty).unwrap(),
        backup::Status::Ready
    );
    predecessor.shutdown().unwrap();
    assert!(backup::marker(path).is_file());
}

fn prune_setting(path: &Path) {
    let database = redb::Database::open(path).unwrap();
    let write = database.begin_write().unwrap();
    {
        let mut table = write
            .open_table(TableDefinition::<&[u8], &[u8]>::new("kv"))
            .unwrap();
        assert!(
            table
                .remove(tuple_key(&[KeyPart::String(&s("setting"))]).as_slice())
                .unwrap()
                .is_some()
        );
    }
    write.commit().unwrap();
}

fn backup_copy(path: &Path) -> PathBuf {
    backup::upgrade_path(&backup::path(path))
}

fn files(path: &Path) -> [PathBuf; 5] {
    [
        path.to_path_buf(),
        backup::path(path),
        backup::marker(path),
        backup::upgrade_path(path),
        backup_copy(path),
    ]
}

fn bytes(path: &Path) -> Vec<Option<Vec<u8>>> {
    files(path)
        .iter()
        .map(|file| std::fs::read(file).ok())
        .collect()
}

fn head_store_with_pruned_backup(directory: &Directory) -> PathBuf {
    let path = head_store(directory);
    with_pre_prune_backup(&path);
    prune_setting(&path);
    path
}

fn place(from: &Path, to: &Path) {
    std::fs::copy(from, to).unwrap();
}

#[test]
fn v8_history_proof_recovers_stale_marker_from_verified_unversioned_original() {
    let directory = Directory::new();
    let path = head_store_with_pruned_backup(&directory);
    let history = backup::path(&path);
    let proof = backup_copy(&path);
    let source = dump(&history);
    let mut marker = std::fs::read(backup::marker(&path)).unwrap();
    assert_eq!(
        run(&history).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeAnalytics)
    );
    assert_eq!(dump(&proof), source);
    let staged = Directory::new();
    let v8 = staged.database();
    Store::initialize(&v8, Options::core(), transcript_predecessor(8), identity())
        .unwrap()
        .shutdown()
        .unwrap();
    let converted = dump(&history);
    let database = redb::Database::open(&v8).unwrap();
    let write = database.begin_write().unwrap();
    for (name, rows) in converted {
        if matches!(
            name.as_str(),
            "storage_metadata"
                | "coordination_work_archive"
                | "coordination_work_archive_task_idx"
                | "session_collection_page"
                | "session_collection_overflow"
                | "session_attachment_reference"
                | "model_incident_rollup"
                | "model_incident_bucket"
                | "model_incident_point"
                | "model_incident_point_group_time_idx"
                | "model_incident_point_model_time_idx"
                | "model_incident_guidance_request"
                | "session_message_captured_idx"
                | "credential_integration_created_idx"
        ) || session::prepared::TABLES.iter().any(|t| t.name == name)
            || name.starts_with("session_diagnostic_")
        {
            continue;
        }
        let mut table = write
            .open_table(TableDefinition::<&[u8], &[u8]>::new(&name))
            .unwrap();
        for (key, value) in rows {
            table.insert(key.as_slice(), value.as_slice()).unwrap();
        }
    }
    write.commit().unwrap();
    drop(database);
    place(&v8, &history);
    let tail = marker.len() - 8;
    if marker[tail..] == std::fs::metadata(&history).unwrap().len().to_be_bytes() {
        marker[tail..].copy_from_slice(
            &std::fs::metadata(&history)
                .unwrap()
                .len()
                .saturating_sub(4096)
                .to_be_bytes(),
        );
        std::fs::write(backup::marker(&path), &marker).unwrap();
    }
    prune_setting(&history);
    let before = bytes(&path);
    assert!(
        upgrade::core(&path, Options::core(), |_| panic!(
            "tampered history requested backup space"
        ))
        .is_err()
    );
    assert!(bytes(&path) == before);
    assert!(!versioned_copy(&history, target().version).exists());
    place(&v8, &history);
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeAnalytics)
    );
    assert_eq!(dump(&history)["kv"], source["kv"]);
    assert_ne!(dump(&history)["kv"], dump(&path)["kv"]);
    assert_eq!(dump(&proof), source);
    assert_eq!(dump(&versioned_copy(&history, target().version)), dump(&v8));
    assert_eq!(run(&path).unwrap(), Outcome::Current);
}

#[test]
fn the_sole_pre_prune_backup_keeps_its_own_verified_copy_before_it_is_upgraded() {
    let directory = Directory::new();
    let path = head_store_with_pruned_backup(&directory);
    let original = dump(&backup::path(&path));
    let main = dump(&path);
    assert!(original["kv"].len() > main["kv"].len());
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeAnalytics)
    );
    assert_eq!(dump(&backup_copy(&path)), original);
    assert_eq!(dump(&backup::upgrade_path(&path)), main);
    let upgraded = dump(&backup::path(&path));
    assert_preserved_except(&original, &upgraded, &REWRITTEN);
    assert_eq!(upgraded["kv"], original["kv"]);
    let store = open(&path);
    assert_eq!(
        store.prepare_pruning(NOW + 1, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
    let restored = directory.0.join("restored.redb");
    place(&backup::path(&path), &restored);
    let copy = open(&restored);
    let snapshot = copy.snapshot().unwrap();
    assert_eq!(
        snapshot
            .scan::<session::TaskTable>(Bound::Unbounded, Bound::Unbounded, 10)
            .unwrap(),
        [task()]
    );
    assert!(
        snapshot
            .get::<resources::KvTable>(&tuple_key(&[KeyPart::String(&s("setting"))]))
            .unwrap()
            .is_some()
    );
    drop(snapshot);
    copy.shutdown().unwrap();
    let before = bytes(&path);
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(bytes(&path), before);
}

#[test]
fn failing_to_preserve_the_backup_copy_leaves_the_store_backup_and_marker_unchanged() {
    let directory = Directory::new();
    let path = head_store_with_pruned_backup(&directory);
    std::fs::create_dir(backup_copy(&path)).unwrap();
    let main = std::fs::read(&path).unwrap();
    let original = std::fs::read(backup::path(&path)).unwrap();
    let marker = std::fs::read(backup::marker(&path)).unwrap();
    assert!(run(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), main);
    assert_eq!(std::fs::read(backup::path(&path)).unwrap(), original);
    assert_eq!(std::fs::read(backup::marker(&path)).unwrap(), marker);
    assert!(Store::open(&path, Options::core(), target()).is_err());
    std::fs::remove_dir(backup_copy(&path)).unwrap();
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeAnalytics)
    );
}

#[test]
fn an_upgrade_interrupted_after_the_backup_step_resumes_to_the_same_result() {
    let reference = Directory::new();
    let path = head_store_with_pruned_backup(&reference);
    let interrupted = Directory::new();
    let resumed = interrupted.database();
    place(&path, &resumed);
    place(&backup::path(&path), &backup::path(&resumed));
    place(&backup::marker(&path), &backup::marker(&resumed));
    run(&path).unwrap();
    place(&backup::path(&path), &backup::path(&resumed));
    place(&backup::marker(&path), &backup::marker(&resumed));
    place(&backup_copy(&path), &backup_copy(&resumed));
    assert_eq!(
        run(&resumed).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeAnalytics)
    );
    assert_eq!(dump(&resumed), dump(&path));
    assert_eq!(bytes(&resumed)[1..3], bytes(&path)[1..3]);
    let store = open(&resumed);
    assert_eq!(
        store.prepare_pruning(NOW + 1, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
}

#[test]
fn an_upgraded_backup_with_a_stale_marker_is_resealed_only_when_its_copy_proves_every_record() {
    let reference = Directory::new();
    let path = head_store_with_pruned_backup(&reference);
    let stale_marker = std::fs::read(backup::marker(&path)).unwrap();
    let original_main = std::fs::read(&path).unwrap();
    let original_backup = std::fs::read(backup::path(&path)).unwrap();
    run(&path).unwrap();
    let stage = |directory: &Directory, copy: bool| {
        let resumed = directory.database();
        std::fs::write(&resumed, &original_main).unwrap();
        place(&backup::path(&path), &backup::path(&resumed));
        std::fs::write(backup::marker(&resumed), &stale_marker).unwrap();
        if copy {
            place(&backup_copy(&path), &backup_copy(&resumed));
        }
        resumed
    };

    let proven = Directory::new();
    let resumed = stage(&proven, true);
    assert_eq!(
        run(&resumed).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeAnalytics)
    );
    assert_eq!(
        std::fs::read(backup::marker(&resumed)).unwrap(),
        std::fs::read(backup::marker(&path)).unwrap()
    );
    let store = open(&resumed);
    assert_eq!(
        store.prepare_pruning(NOW + 1, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();

    let unproven = Directory::new();
    let resumed = stage(&unproven, false);
    let before = bytes(&resumed);
    assert!(run(&resumed).is_err());
    assert_eq!(bytes(&resumed), before);

    let mismatched = Directory::new();
    let resumed = stage(&mismatched, false);
    place(&backup::upgrade_path(&path), &backup_copy(&resumed));
    let before = bytes(&resumed);
    assert!(run(&resumed).is_err());
    assert_eq!(bytes(&resumed), before);
    assert_ne!(
        std::fs::read(backup_copy(&resumed)).unwrap(),
        original_backup
    );
}

#[test]
fn a_backup_copy_that_differs_from_the_predecessor_backup_refuses_without_writes() {
    let directory = Directory::new();
    let path = head_store_with_pruned_backup(&directory);
    place(&path, &backup_copy(&path));
    let before = bytes(&path);
    assert!(run(&path).is_err());
    assert_eq!(bytes(&path)[..3], before[..3]);
    assert_eq!(bytes(&path)[4], before[4]);
    assert!(Store::open(&path, Options::core(), target()).is_err());
}

#[test]
fn a_failure_while_rewriting_the_backup_leaves_every_file_unchanged() {
    let directory = Directory::new();
    let path = head_store_with_pruned_backup(&directory);
    corrupt_last_session(&backup::path(&path));
    let main = dump(&path);
    let backup_rows = dump(&backup::path(&path));
    let marker = std::fs::read(backup::marker(&path)).unwrap();
    for _ in 0..2 {
        assert!(run(&path).is_err());
        assert_eq!(dump(&path), main);
        assert_eq!(dump(&backup::path(&path)), backup_rows);
        assert_eq!(std::fs::read(backup::marker(&path)).unwrap(), marker);
        assert!(Store::open(&path, Options::core(), target()).is_err());
    }
}

#[test]
fn a_tampered_marker_still_blocks_cleanup_after_an_upgrade() {
    let directory = Directory::new();
    let path = head_store_with_pruned_backup(&directory);
    run(&path).unwrap();
    std::fs::write(backup::marker(&path), b"tampered").unwrap();
    let store = open(&path);
    assert!(matches!(
        store.prepare_pruning(NOW + 1, plenty).unwrap(),
        backup::Status::Blocked { .. }
    ));
    store.shutdown().unwrap();
}

#[test]
fn all_predecessors_are_recognized_from_the_live_declarations() {
    let mut names = target()
        .tables()
        .iter()
        .map(|table| table.name)
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names.len(), 85);
    assert_eq!(before_mcp_events().tables().len(), 56);
    assert_eq!(before_incidents().tables().len(), 54);
    assert_eq!(before_analytics().tables().len(), 53);
    assert!(
        model_incident::TABLES
            .iter()
            .chain(mcp_events::TABLES)
            .chain([&TableDeclaration::of::<resources::UsageAnalyticsRequestTable>()])
            .all(|table| target().tables().contains(table))
    );
    assert_eq!(
        resources::UsageAnalyticsRequestTable::NAME,
        "usage_analytics_request"
    );
}

fn ledger(id: &str, session: &str, number: i64, key: &str, time: i64) -> resources::Request {
    resources::Request {
        id: s(id),
        session_id: s(session),
        request: number,
        prompt_cache_key: s(key),
        time_created: time,
        ..request()
    }
}

fn facts(store: &Store) -> Vec<resources::UsageAnalyticsRequest> {
    store
        .snapshot()
        .unwrap()
        .scan::<resources::UsageAnalyticsRequestTable>(
            Bound::Unbounded,
            Bound::Unbounded,
            usize::MAX,
        )
        .unwrap()
}

fn fact_ids_by_time(store: &Store) -> Vec<String> {
    store
        .snapshot()
        .unwrap()
        .index_range::<resources::UsageAnalyticsRequestTable>(
            "usage_analytics_request_time_created_id_idx",
            ycoding_store::IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: None,
                order: ycoding_store::IndexOrder::Ascending,
                after: None,
                limit: usize::MAX,
            },
        )
        .unwrap()
        .into_iter()
        .map(|entry| entry.record.id.as_str().unwrap().to_owned())
        .collect()
}

fn with_ledger(store: &Store) {
    store
        .submit(|tx| {
            session::SessionTable::insert(tx, &session_row("ses_gone", None))?;
            resources::RequestTable::insert(
                tx,
                &resources::Request {
                    source: s("title"),
                    cache_read_reported: Some(1),
                    cache_write_reported: None,
                    timing: Some(
                        Document::new(json(
                            r#"{"generatedTokens":12,"generationDurationNs":2000000000}"#,
                        ))
                        .unwrap(),
                    ),
                    cost: None,
                    ..ledger("prq_child", "ses_child", 1, "abcdefghijkl", 7)
                },
            )?;
            resources::RequestTable::insert(
                tx,
                &resources::Request {
                    source: s("custom-source"),
                    agent: s("custom-agent"),
                    continuation: s("unknown-mode"),
                    invalidation: s("other-reason"),
                    attempts: 3,
                    ..ledger("prq_label", "ses_root", 2, "ab😀cdefghi", 9)
                },
            )?;
            resources::RequestTable::insert(
                tx,
                &ledger("prq_orphan", "ses_gone", 1, "orphan", 11),
            )?;
            tx.delete::<session::SessionTable>(&tuple_key(&[KeyPart::String(&s("ses_gone"))]))?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn fact(
    request: resources::Request,
    task_path: &str,
    prompt_cache_key: &str,
) -> resources::UsageAnalyticsRequest {
    resources::UsageAnalyticsRequest {
        outcome: None,
        id: request.id,
        session_id: request.session_id,
        project_id: s("prj_one"),
        directory: s("/project"),
        workspace_id: None,
        session_updated: 2,
        agent: request.agent,
        source: request.source,
        model: request.model,
        usage_anchor: None,
        task_path: Document::new(json(task_path)).unwrap(),
        request: request.request,
        attempts: request.attempts,
        continuation: request.continuation,
        invalidation: request.invalidation,
        prompt_cache_key: s(prompt_cache_key),
        usage_reported: None,
        cache_read_reported: request.cache_read_reported,
        cache_write_reported: request.cache_write_reported,
        tokens: request.tokens,
        cost: request.cost,
        timing: request.timing,
        time_created: request.time_created,
    }
}

#[test]
fn the_head_predecessor_backfills_report_facts_from_its_retained_ledger_only() {
    let directory = Directory::new();
    let path = directory.database();
    let store = Store::initialize(&path, Options::core(), before_analytics(), identity()).unwrap();
    seed(&store);
    with_ledger(&store);
    store.shutdown().unwrap();
    strip_origin(&path);
    to_predecessor_layout(&path);
    let before = dump(&path);
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeAnalytics)
    );
    assert_preserved_except(&before, &dump(&path), &REWRITTEN);
    let store = open(&path);
    let requests = store
        .snapshot()
        .unwrap()
        .scan::<resources::RequestTable>(Bound::Unbounded, Bound::Unbounded, 10)
        .unwrap();
    assert_eq!(
        requests
            .iter()
            .map(|row| row.id.as_str().unwrap())
            .collect::<Vec<_>>(),
        ["prq_child", "prq_label", "prq_one", "prq_orphan"]
    );
    let by_id = |id: &str| {
        requests
            .iter()
            .find(|row| row.id.as_str() == Some(id))
            .unwrap()
            .clone()
    };
    assert_eq!(
        facts(&store),
        [
            fact(by_id("prq_child"), r#"["ses_child"]"#, "abcdefgh"),
            fact(by_id("prq_label"), "[]", "ab😀cdef"),
            fact(by_id("prq_one"), "[]", "key"),
        ]
    );
    assert_eq!(
        fact_ids_by_time(&store),
        ["prq_one", "prq_child", "prq_label"]
    );
    store.shutdown().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(dump(&backup::upgrade_path(&path)), before);
}

#[test]
fn the_analytics_predecessor_keeps_its_facts_verbatim_and_resurrects_no_expired_fact() {
    let directory = Directory::new();
    let path = directory.database();
    let captured = resources::UsageAnalyticsRequest {
        project_id: s("prj_captured"),
        directory: s("/captured"),
        workspace_id: Some(s("wrk_captured")),
        session_updated: 99,
        usage_anchor: Some(
            Document::new(json(r#"{"sessionID":"ses_root","inputID":"msg_input"}"#)).unwrap(),
        ),
        task_path: Document::new(json(r#"["ses_old_task"]"#)).unwrap(),
        prompt_cache_key: s("capture1"),
        ..fact(request(), "[]", "key")
    };
    let store = Store::initialize(&path, Options::core(), before_incidents(), identity()).unwrap();
    seed(&store);
    let stored = captured.clone();
    store
        .submit(move |tx| {
            resources::RequestTable::insert(tx, &ledger("prq_two", "ses_root", 2, "expired", 6))?;
            resources::UsageAnalyticsRequestTable::insert(tx, &stored)
        })
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();
    strip_origin(&path);
    let before = dump(&path);
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeIncidents)
    );
    assert_preserved_except(&before, &dump(&path), &[]);
    let store = open(&path);
    assert_eq!(facts(&store), [captured]);
    store.shutdown().unwrap();
}

#[test]
fn a_failure_while_backfilling_facts_leaves_the_original_store_intact() {
    let directory = Directory::new();
    let path = directory.database();
    let store = Store::initialize(&path, Options::core(), before_analytics(), identity()).unwrap();
    seed(&store);
    store
        .submit(|tx| {
            session::SessionTable::insert(tx, &session_row("ses_cycle_a", None))?;
            session::SessionTable::insert(tx, &session_row("ses_cycle_b", Some("ses_cycle_a")))?;
            session::SessionTable::put(tx, &session_row("ses_cycle_a", Some("ses_cycle_b")))?;
            resources::RequestTable::insert(
                tx,
                &ledger("prq_zzz_cycle", "ses_cycle_a", 1, "cycle", 8),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();
    strip_origin(&path);
    to_predecessor_layout(&path);
    let before = dump(&path);
    for _ in 0..2 {
        assert!(run(&path).is_err());
        assert_eq!(dump(&path), before);
        assert!(Store::open(&path, Options::core(), target()).is_err());
    }
    assert_eq!(dump(&backup::upgrade_path(&path)), before);
}

fn remove_request_raw(path: &Path, row: &resources::Request) {
    let database = redb::Database::open(path).unwrap();
    let write = database.begin_write().unwrap();
    let primary = tuple_key(&[KeyPart::String(&row.id)]);
    for (table, key) in [
        ("session_provider_request", primary.clone()),
        (
            "session_provider_request_session_request_idx",
            tuple_key(&[KeyPart::String(&row.session_id), KeyPart::I64(row.request)]),
        ),
        (
            "session_provider_request_session_source_idx",
            tuple_key(&[
                KeyPart::Bytes(&tuple_key(&[
                    KeyPart::String(&row.session_id),
                    KeyPart::String(&row.source),
                ])),
                KeyPart::Bytes(&primary),
            ]),
        ),
    ] {
        let mut table = write
            .open_table(TableDefinition::<&[u8], &[u8]>::new(table))
            .unwrap();
        assert!(table.remove(key.as_slice()).unwrap().is_some(), "{key:?}");
    }
    write.commit().unwrap();
}

#[test]
fn the_pre_prune_backup_backfills_facts_from_its_own_ledger_and_still_verifies() {
    let directory = Directory::new();
    let path = head_store(&directory);
    with_pre_prune_backup(&path);
    remove_request_raw(&path, &request());
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::BeforeAnalytics)
    );
    let store = open(&path);
    assert!(facts(&store).is_empty());
    assert_eq!(
        store.prepare_pruning(NOW + 1, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
    let restored = directory.0.join("restored.redb");
    place(&backup::path(&path), &restored);
    let copy = open(&restored);
    assert_eq!(facts(&copy), [fact(request(), "[]", "key")]);
    assert_eq!(fact_ids_by_time(&copy), ["prq_one"]);
    copy.shutdown().unwrap();
    let before = bytes(&path);
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert_eq!(bytes(&path), before);
}

fn immediate_predecessor_catalog() -> Catalog {
    Catalog::new(
        13,
        Box::leak(
            native::catalog(native::DatabaseKind::Core)
                .tables()
                .iter()
                .copied()
                .filter(|table| !ycoding_store::session::prepared::TABLES.contains(table))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
    )
}

#[test]
fn immediate_predecessor_populated_upgrade_tracks_and_cleans_only_owned_rollback_copies_after_readiness()
 {
    let directory = Directory::new();
    let path = directory.database();
    let predecessor = immediate_predecessor_catalog();
    let store = Store::initialize(&path, Options::core(), predecessor, identity()).unwrap();
    seed_project(&store);
    let mut root_session = session_row("ses_root", None);
    root_session.title = s("immediate predecessor session");
    let child_session = session_row("ses_child", Some("ses_root"));
    let seeded_task = task();
    let tx_root = root_session.clone();
    let tx_child = child_session.clone();
    let tx_task = seeded_task.clone();
    store
        .submit(move |tx| {
            session::SessionTable::insert(tx, &tx_root)?;
            session::SessionTable::insert(tx, &tx_child)?;
            session::TaskTable::insert(tx, &tx_task)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        store.prepare_pruning(NOW, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();

    let user_backup = directory.0.join("ycoding.redb.user-backup");
    std::fs::write(&user_backup, b"user-owned-backup").unwrap();

    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::DiagnosticWindows)
    );

    let target_version = native::catalog(native::DatabaseKind::Core).version;
    let primary_backup = versioned_copy(&path, target_version);
    let pre_prune = backup::path(&path);
    let pre_prune_marker = backup::marker(&path);
    let pre_prune_upgrade_backup = versioned_copy(&pre_prune, target_version);
    let manifest = upgrade::rollback_manifest_path(&path);

    // Before verified readiness: rollback copies and committed manifest remain on disk.
    assert!(primary_backup.exists());
    assert!(pre_prune_upgrade_backup.exists());
    assert!(manifest.exists());

    // Restart between commit and cleanup: re-running upgrade::core is a no-op and keeps rollback.
    assert_eq!(run(&path).unwrap(), Outcome::Current);
    assert!(primary_backup.exists());
    assert!(pre_prune_upgrade_backup.exists());
    assert!(manifest.exists());

    let expected_reclaimed = std::fs::metadata(&primary_backup).unwrap().len()
        + std::fs::metadata(&pre_prune_upgrade_backup).unwrap().len();

    // Target reopen verifies populated rows; cleanup runs only after verified readiness.
    let reopened = open(&path);
    let snapshot = reopened.snapshot().unwrap();
    let loaded_session = snapshot
        .get::<session::SessionTable>(&session::SessionTable::primary_key(&root_session))
        .unwrap()
        .unwrap();
    assert_eq!(loaded_session.title, root_session.title);
    let loaded_task = snapshot
        .get::<session::TaskTable>(&session::TaskTable::primary_key(&seeded_task))
        .unwrap()
        .unwrap();
    assert_eq!(loaded_task.description, seeded_task.description);
    drop(snapshot);

    let report = upgrade::cleanup_verified_rollback(&path, reopened.metadata()).unwrap();
    assert_eq!(report.reclaimed_bytes, expected_reclaimed);
    println!(
        "rollback reclaimed_bytes={} removed={} retained={}",
        report.reclaimed_bytes,
        report.removed.len(),
        report.retained.len()
    );
    assert_eq!(report.removed.len(), 2);
    assert!(report.removed.contains(&primary_backup));
    assert!(report.removed.contains(&pre_prune_upgrade_backup));
    assert!(report.retained.is_empty());
    assert!(report.manifest_removed);

    // Only manifest-owned rollback copies and the manifest were removed.
    assert!(!primary_backup.exists());
    assert!(!pre_prune_upgrade_backup.exists());
    assert!(!manifest.exists());
    assert!(pre_prune.exists());
    assert!(pre_prune_marker.exists());
    assert_eq!(std::fs::read(&user_backup).unwrap(), b"user-owned-backup");

    // Idempotent repeat cleanup does nothing.
    let repeat = upgrade::cleanup_verified_rollback(&path, reopened.metadata()).unwrap();
    assert!(repeat.removed.is_empty());
    assert_eq!(repeat.reclaimed_bytes, 0);
    assert!(repeat.retained.is_empty());
    assert!(!repeat.manifest_removed);
    reopened.shutdown().unwrap();
}

#[test]
fn rollback_cleanup_refuses_mismatched_symlink_unowned_unsealed_and_retries_permission_denial() {
    let directory = Directory::new();
    let path = directory.database();
    let predecessor = immediate_predecessor_catalog();
    let store = Store::initialize(&path, Options::core(), predecessor, identity()).unwrap();
    seed_project(&store);
    store
        .submit(|tx| session::SessionTable::insert(tx, &session_row("ses_guard", None)))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        store.prepare_pruning(NOW, plenty).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();

    // Disk-full refusal creates no committed manifest and leaves store intact.
    assert!(upgrade::core(&path, Options::core(), |_| Ok(0)).is_err());
    assert!(!upgrade::rollback_manifest_path(&path).exists());

    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::DiagnosticWindows)
    );
    let target_version = native::catalog(native::DatabaseKind::Core).version;
    let primary_backup = versioned_copy(&path, target_version);
    let pre_prune = backup::path(&path);
    let pre_prune_marker = backup::marker(&path);
    let pre_prune_upgrade_backup = versioned_copy(&pre_prune, target_version);
    let manifest = upgrade::rollback_manifest_path(&path);
    let user_backup = directory.0.join("ycoding.redb.user-backup");
    std::fs::write(&user_backup, b"keep-user-data").unwrap();

    let reopened = open(&path);
    let active_metadata = reopened.metadata().clone();

    // 1) Wrong database identity / generation (e.g. rolled back or replaced store) retains all.
    let wrong_meta = Metadata::new([0x55; 16], active_metadata.generation + 1);
    let mismatch = upgrade::cleanup_verified_rollback(&path, &wrong_meta).unwrap();
    assert!(mismatch.removed.is_empty());
    assert!(!mismatch.manifest_removed);
    assert!(
        mismatch
            .retained
            .iter()
            .all(|item| item.reason == upgrade::RetainedReason::DatabaseIdentityMismatch)
    );
    assert!(primary_backup.exists());
    assert!(pre_prune_upgrade_backup.exists());

    // 2) Unsealed pre-prune backup retains its pre-upgrade recovery copy.
    let saved_marker = std::fs::read(&pre_prune_marker).unwrap();
    std::fs::remove_file(&pre_prune_marker).unwrap();
    let unsealed = upgrade::cleanup_verified_rollback(&path, &active_metadata).unwrap();
    assert!(unsealed.removed.contains(&primary_backup));
    assert!(!primary_backup.exists());
    assert!(pre_prune_upgrade_backup.exists());
    assert!(!unsealed.manifest_removed);
    assert!(unsealed.retained.iter().any(|item| {
        item.path == pre_prune_upgrade_backup
            && item.reason == upgrade::RetainedReason::PrePruneBackupUnsealed
    }));
    std::fs::write(&pre_prune_marker, saved_marker).unwrap();
    let moved = directory.0.join("preserved-snapshot");
    std::fs::rename(&pre_prune, &moved).unwrap();
    let missing = upgrade::cleanup_verified_rollback(&path, &active_metadata).unwrap();
    assert!(missing.removed.is_empty());
    assert!(pre_prune_upgrade_backup.is_file());
    assert!(manifest.is_file());
    std::fs::rename(moved, &pre_prune).unwrap();

    // 3) Tampered manifest with non-owned path and symlinked rollback entry refuses both.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let symlink_backup = versioned_copy(&path, target_version);
        symlink(&user_backup, &symlink_backup).unwrap();
        let raw = std::fs::read_to_string(&manifest).unwrap();
        let poisoned = format!(
            "{raw}entry={}\nentry={}\nentry={}\n",
            user_backup.file_name().unwrap().to_string_lossy(),
            pre_prune.file_name().unwrap().to_string_lossy(),
            symlink_backup.file_name().unwrap().to_string_lossy(),
        );
        std::fs::write(&manifest, &poisoned).unwrap();

        // 4) Permission denial on directory preserves manifest and retries after restore.
        std::fs::set_permissions(&directory.0, std::fs::Permissions::from_mode(0o555)).unwrap();
        let denied = upgrade::cleanup_verified_rollback(&path, &active_metadata).unwrap();
        std::fs::set_permissions(&directory.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(denied.removed.is_empty());
        assert!(!denied.manifest_removed);
        assert!(pre_prune_upgrade_backup.exists());
        assert!(
            denied
                .retained
                .iter()
                .any(|item| matches!(item.reason, upgrade::RetainedReason::RemoveFailed(_)))
        );
        assert!(
            denied
                .retained
                .iter()
                .any(|item| item.reason == upgrade::RetainedReason::PathNotOwned)
        );
        assert!(
            denied
                .retained
                .iter()
                .any(|item| item.reason == upgrade::RetainedReason::SymlinkOrNonRegularFile)
        );
        assert_eq!(std::fs::read(&user_backup).unwrap(), b"keep-user-data");
        assert!(pre_prune.exists());

        // Restore clean manifest (remaining retryable copy only) and verify retry succeeds.
        std::fs::remove_file(&symlink_backup).unwrap();
        std::fs::write(&manifest, raw).unwrap();
        let retried = upgrade::cleanup_verified_rollback(&path, &active_metadata).unwrap();
        assert_eq!(retried.removed, vec![pre_prune_upgrade_backup.clone()]);
        assert!(retried.reclaimed_bytes > 0);
        assert!(retried.retained.is_empty());
        assert!(retried.manifest_removed);
        assert!(!pre_prune_upgrade_backup.exists());
        assert!(!manifest.exists());
        assert_eq!(std::fs::read(&user_backup).unwrap(), b"keep-user-data");
        assert!(pre_prune.exists());
        assert!(pre_prune_marker.exists());
    }
    reopened.shutdown().unwrap();
}

#[test]
fn rollback_cleanup_preserves_a_replacement_at_the_same_path() {
    let directory = Directory::new();
    let path = directory.database();
    let store = Store::initialize(
        &path,
        Options::core(),
        immediate_predecessor_catalog(),
        identity(),
    )
    .unwrap();
    store.shutdown().unwrap();
    assert_eq!(
        run(&path).unwrap(),
        Outcome::Upgraded(Predecessor::DiagnosticWindows)
    );
    let copy = versioned_copy(&path, target().version);
    let size = std::fs::metadata(&copy).unwrap().len();
    std::fs::rename(&copy, directory.0.join("original")).unwrap();
    let replacement = std::fs::File::create_new(&copy).unwrap();
    replacement.set_len(size).unwrap();
    drop(replacement);
    let reopened = open(&path);
    let report = upgrade::cleanup_verified_rollback(&path, reopened.metadata()).unwrap();
    reopened.shutdown().unwrap();
    assert!(
        copy.is_file(),
        "the upgrade did not create this replacement"
    );
    assert!(report.removed.is_empty());
    assert_eq!(report.reclaimed_bytes, 0);
    assert_eq!(report.retained.len(), 1);
}
