use redb::{Database, TableDefinition};
use std::ops::Bound;
use ycoding_schema::parse_json;
use ycoding_store::{
    Catalog, Error, IndexOrder, IndexQuery, Metadata, Options, Store, TableDeclaration, TableSpec,
    project, session,
};

const CATALOG: Catalog = Catalog::new(
    1,
    &[
        TableDeclaration::of::<project::ProjectTable>(),
        TableDeclaration::of::<project::WorkspaceTable>(),
        TableDeclaration::of::<project::DirectoryTable>(),
        TableDeclaration::of::<project::PermissionTable>(),
        TableDeclaration::of::<ycoding_store::database_format::MigrationTable>(),
        TableDeclaration::of::<ycoding_store::database_format::DatabaseFormatTable>(),
        TableDeclaration::of::<session::SequenceTable>(),
        TableDeclaration::of::<session::EventTable>(),
        TableDeclaration::of::<session::SessionTable>(),
        TableDeclaration::of::<session::MessageTable>(),
        TableDeclaration::of::<session::PendingTable>(),
        TableDeclaration::of::<session::AdmissionReceiptTable>(),
        TableDeclaration::of::<session::TodoTable>(),
        TableDeclaration::of::<session::TodoStateTable>(),
        TableDeclaration::of::<session::FileChangeTable>(),
        TableDeclaration::of::<session::TaskTable>(),
        TableDeclaration::of::<session::NotificationTable>(),
        TableDeclaration::of::<session::ManifestTable>(),
        TableDeclaration::of::<session::JobTable>(),
        TableDeclaration::of::<session::RevisionTable>(),
        TableDeclaration::of::<session::ContextStateTable>(),
        TableDeclaration::of::<session::ExclusionTable>(),
        TableDeclaration::of::<session::InstructionEntryTable>(),
        TableDeclaration::of::<session::InstructionBlobTable>(),
        TableDeclaration::of::<session::InstructionStateTable>(),
        TableDeclaration::of::<ycoding_store::resources::CredentialTable>(),
        TableDeclaration::of::<ycoding_store::resources::KvTable>(),
        TableDeclaration::of::<ycoding_store::resources::ShellTable>(),
        TableDeclaration::of::<ycoding_store::resources::ConsentTable>(),
        TableDeclaration::of::<ycoding_store::resources::MigrationTable>(),
        TableDeclaration::of::<ycoding_store::resources::SequenceTable>(),
        TableDeclaration::of::<ycoding_store::resources::ContinuationGenerationTable>(),
        TableDeclaration::of::<ycoding_store::resources::ContinuationTable>(),
        TableDeclaration::of::<ycoding_store::resources::StateBlobTable>(),
        TableDeclaration::of::<ycoding_store::resources::StateLinkTable>(),
        TableDeclaration::of::<ycoding_store::resources::RequestTable>(),
        TableDeclaration::of::<ycoding_store::resources::UsageTable>(),
        TableDeclaration::of::<ycoding_store::resources::LatencyTable>(),
        TableDeclaration::of::<ycoding_store::analytics::DeliveryTable>(),
        TableDeclaration::of::<ycoding_store::analytics::IntentTable>(),
        TableDeclaration::of::<ycoding_store::coordination::GroupTable>(),
        TableDeclaration::of::<ycoding_store::coordination::MemberTable>(),
    ],
);

fn root() -> project::Project {
    project::Project {
        id: "p".into(),
        worktree: "/p".into(),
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
    }
}

fn record(id: &str) -> session::Session {
    session::Session {
        id: id.into(),
        project_id: "p".into(),
        workspace_id: None,
        parent_id: None,
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: "".into(),
        path: None,
        title: "title".into(),
        cost: -0.0,
        tokens_input: -1,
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
        time_created: i64::MIN,
        time_updated: i64::MAX,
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

fn message(seq: i64) -> session::Message {
    session::Message {
        id: format!("msg_{seq}").as_str().into(),
        session_id: "s".into(),
        type_: "synthetic".into(),
        seq,
        time_created: seq,
        time_updated: seq,
        data: parse_json(r#"{"text":"hi"}"#).unwrap(),
    }
}

#[test]
fn one_unreadable_record_is_reported_in_place_and_its_neighbours_are_still_read() {
    let directory =
        std::env::temp_dir().join(format!("ycoding-store-record-items-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("core.redb");
    let store =
        Store::initialize(&path, Options::core(), CATALOG, Metadata::new([2; 16], 1)).unwrap();
    store
        .submit(|tx| {
            project::ProjectTable::put(tx, &root())?;
            session::SessionTable::insert(tx, &record("s"))?;
            (1..=3).try_for_each(|seq| session::MessageTable::insert(tx, &message(seq)))
        })
        .unwrap()
        .wait()
        .unwrap();
    drop(store);

    let broken = session::MessageTable::primary_key(&message(2));
    let database = Database::open(&path).unwrap();
    let write = database.begin_write().unwrap();
    write
        .open_table(TableDefinition::<&[u8], &[u8]>::new(
            session::MessageTable::NAME,
        ))
        .unwrap()
        .insert(broken.as_slice(), [1u8, 9, 9].as_slice())
        .unwrap();
    write.commit().unwrap();
    drop(database);

    let store = Store::open(&path, Options::core(), CATALOG).unwrap();
    let snapshot = store.snapshot().unwrap();
    let mut lower = Bound::Unbounded;
    let mut walked = Vec::new();
    loop {
        let page = snapshot
            .scan_each::<session::MessageTable>(
                lower.as_ref().map(Vec::as_slice),
                Bound::Unbounded,
                1,
            )
            .unwrap();
        let Some((key, row)) = page.into_iter().next() else {
            break;
        };
        walked.push(row.map(|row| row.seq).map_err(|error| error.stops_start()));
        lower = Bound::Excluded(key);
    }
    assert_eq!(walked, [Ok(1), Err(false), Ok(3)]);

    let indexed = snapshot
        .index_range_each::<session::MessageTable>(
            "session_message_session_seq_idx",
            IndexQuery {
                prefix: None,
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                after: None,
                order: IndexOrder::Ascending,
                limit: 10,
            },
        )
        .unwrap();
    assert_eq!(
        indexed
            .into_iter()
            .map(|(_, row)| row.map(|row| row.seq).map_err(|error| error.stops_start()))
            .collect::<Vec<_>>(),
        [Ok(1), Err(false), Ok(3)]
    );
    let mut visited = Vec::new();
    snapshot
        .index_range_visit::<session::MessageTable>(
            "session_message_session_seq_idx",
            IndexQuery {
                prefix: None,
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                after: None,
                order: IndexOrder::Descending,
                limit: usize::MAX,
            },
            |_, row| {
                visited.push(row.map(|row| row.seq).map_err(|error| error.stops_start()));
                Ok(match visited.len() {
                    2 => std::ops::ControlFlow::Break(()),
                    _ => std::ops::ControlFlow::Continue(()),
                })
            },
        )
        .unwrap();
    assert_eq!(visited, [Ok(3), Err(false)]);
    drop(snapshot);

    let newest_first = |tx: &mut ycoding_store::Write<'_>| {
        let rows = tx.index_range_each::<session::MessageTable>(
            "session_message_session_seq_idx",
            IndexQuery {
                prefix: None,
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                after: None,
                order: IndexOrder::Descending,
                limit: 10,
            },
        )?;
        Ok::<_, Error>(
            rows.into_iter()
                .map(|(_, row)| row.map(|row| row.seq).map_err(|error| error.stops_start()))
                .collect::<Vec<_>>(),
        )
    };
    let walked = store
        .submit(move |tx| {
            session::MessageTable::insert(tx, &message(4))?;
            let walked = newest_first(tx)?;
            session::MessageTable::insert(tx, &message(5))?;
            Ok(walked)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(walked, [Ok(4), Ok(3), Err(false), Ok(1)]);

    let aborted = store
        .submit(|tx| {
            session::MessageTable::insert(tx, &message(6))?;
            let outer = tx.index_range_each::<session::MessageTable>(
                "no_such_index",
                IndexQuery {
                    prefix: None,
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    after: None,
                    order: IndexOrder::Ascending,
                    limit: 1,
                },
            );
            assert!(outer.is_err());
            Ok(())
        })
        .unwrap()
        .wait();
    assert!(aborted.is_err());

    let snapshot = store.snapshot().unwrap();
    let stored = snapshot
        .scan_each::<session::MessageTable>(Bound::Unbounded, Bound::Unbounded, 10)
        .unwrap();
    assert_eq!(stored.len(), 5);
    drop(snapshot);
    drop(store);
    std::fs::remove_dir_all(&directory).unwrap();
}
