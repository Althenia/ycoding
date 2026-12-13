use super::{Directory, Isolated, Runtime, support};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};
use ycoding_core::ycoding_store::{
    Catalog, KeyPart, Metadata, Options, Store, TableDeclaration, backup, native, project,
    session::SessionTable, tuple_key,
};

fn previous() -> Catalog {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    Catalog::new(
        5,
        TABLES.get_or_init(|| {
            native::catalog(native::DatabaseKind::Core)
                .tables()
                .iter()
                .copied()
                .map(ycoding_core::ycoding_store::upgrade::before_read_projections)
                .filter(|t| {
                    !t.name.starts_with("session_transcript_")
                        && !t.name.starts_with("session_diagnostic_")
                        && ![
                            "provider_quota_snapshot",
                            "provider_quota_sample",
                            "usage_fact",
                            "usage_fact_backfill",
                            "consumer_cursor",
                            "workspace_view",
                            "workspace_view_source",
                            "external_invocation",
                            "session_admission_receipt",
                            "session_attachment_retirement",
                            "session_collection_page",
                            "session_attachment_reference",
                        ]
                        .contains(&t.name)
                })
                .collect()
        }),
    )
}

fn pre_upgrade_copy(file: &Path) -> PathBuf {
    let mut path = backup::path(file).into_os_string();
    path.push(format!(
        ".pre-upgrade-v{}-backup",
        native::catalog(native::DatabaseKind::Core).version
    ));
    path.into()
}

const ATTACHMENT: &[u8] = b"original synthetic attachment";

fn attachments(file: &Path) -> ycoding_core::resources::attachment_store::Store {
    ycoding_core::resources::attachment_store::Store::new(
        file.parent().unwrap().join("data/ycoding"),
    )
    .unwrap()
}

fn seed(file: &Path, worktree: &Path) {
    use ycoding_core::ycoding_schema::{DomainEncode, parse_json, stringify_json};
    use ycoding_core::ycoding_store::session::{Message, MessageTable};
    let content = attachments(file).import(ATTACHMENT).unwrap();
    let body = parse_json(&format!(
        r#"{{"text":"attachment","time":{{"created":1}},"files":[{{"content":{},"mime":"text/plain"}}]}}"#,
        stringify_json(&content.encode())
    )).unwrap();
    let store = Store::initialize(
        file,
        Options::core(),
        previous(),
        Metadata::new([61; 16], 3),
    )
    .unwrap();
    let location = worktree.to_str().unwrap().to_owned();
    store
        .submit(move |tx| {
            let mut row = support::record("ses_fixture");
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64;
            row.time_created = now;
            row.time_updated = now;
            row.directory = location.clone().into();
            row.workspace_id = Some("wrk_fixture".into());
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: row.project_id.clone(),
                    worktree: row.directory.clone(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![location.clone().into()],
                    commands: None,
                },
            )?;
            project::WorkspaceTable::insert(
                tx,
                &project::Workspace {
                    id: "wrk_fixture".into(),
                    type_: "worktree".into(),
                    name: "fixture".into(),
                    branch: Some("fixture-branch".into()),
                    directory: Some(location.into()),
                    extra: None,
                    project_id: row.project_id.clone(),
                    time_used: 1,
                },
            )?;
            SessionTable::insert(tx, &row)?;
            MessageTable::insert(
                tx,
                &Message {
                    id: "msg_fixture_attachment".into(),
                    session_id: row.id,
                    type_: "user".into(),
                    seq: 0,
                    time_created: now,
                    time_updated: now,
                    data: body,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        store.prepare_pruning(1, |_| Ok(u64::MAX)).unwrap(),
        backup::Status::Ready
    );
    store.shutdown().unwrap();
}

#[test]
#[ignore = "invoked in a child process to interrupt a disposable backup write"]
fn exit_during_backup_write() {
    let file = std::env::var_os("YCODING_TEST_INTERRUPTED_BACKUP").unwrap();
    let db = redb::Database::open(file).unwrap();
    db.begin_write().unwrap().commit().unwrap();
    let write = db.begin_write().unwrap();
    write
        .open_table(redb::TableDefinition::<&[u8], &[u8]>::new(
            "storage_metadata",
        ))
        .unwrap()
        .insert(b"catalog_manifest".as_slice(), b"uncommitted".as_slice())
        .unwrap();
    std::process::exit(23);
}

fn interrupt(backup: &Path) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "store_recovery::exit_during_backup_write",
            "--ignored",
        ])
        .env("YCODING_TEST_INTERRUPTED_BACKUP", backup)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(23));
    assert!(matches!(
        redb::ReadOnlyDatabase::open(backup),
        Err(redb::DatabaseError::RepairAborted)
    ));
}

#[compio::test]
async fn interrupted_pre_prune_upgrade_restarts_with_session_and_worktree_intact() {
    let directory = Directory::new();
    let file = directory.0.join("synthetic.redb");
    let worktree = directory.0.join("checkout");
    fs::create_dir(&worktree).unwrap();
    seed(&file, &worktree);
    let backup = backup::path(&file);
    let preserved = pre_upgrade_copy(&file);
    fs::copy(&backup, &preserved).unwrap();
    let before = fs::read(&preserved).unwrap();
    interrupt(&backup);
    for boot in 0..3 {
        if boot == 1 {
            // The migration commit reached disk, but a later writer exited
            // before closing that same backup. Its rows must still be proven.
            interrupt(&backup);
            interrupt(&file);
        }
        let mut cmd = directory.isolated("test-v1", "latest");
        const PASSWORD: &str = "storage-fixture";
        cmd.env("YCODING_DB", &file)
            .env("YCODING_PASSWORD", PASSWORD);
        let mut runtime = Runtime::spawn(cmd, &["--stdio", "--port", "0"]);
        use prost::Message;
        use ycoding_protocol::v5;
        let ready = ycoding_core::ycoding_schema::parse_json(&runtime.ready()).unwrap();
        let url = super::string(&ready, "url");
        let address = url.strip_prefix("http://").unwrap().parse().unwrap();
        let mut client =
            support::Client::open(address, &[("authorization", support::basic(PASSWORD))])
                .await
                .unwrap();
        let listed: v5::SessionListResult = support::success(
            client
                .call(
                    "session.list",
                    support::machine(),
                    v5::SessionListRequest {
                        query: Default::default(),
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        assert!(
            listed
                .data
                .data
                .items
                .iter()
                .any(|row| support::units(&row.id) == "ses_fixture")
        );
        drop(client);
        drop(runtime.child.stdin.take());
        assert!(runtime.wait().success());
        let store = Store::open(
            &file,
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
        )
        .unwrap();
        assert_eq!(store.metadata(), &Metadata::new([61; 16], 3));
        let snap = store.snapshot().unwrap();
        let get_key = |s: &str| tuple_key(&[KeyPart::String(&s.into())]);
        let session = snap
            .get::<SessionTable>(&get_key("ses_fixture"))
            .unwrap()
            .unwrap();
        let workspace = snap
            .get::<project::WorkspaceTable>(&get_key("wrk_fixture"))
            .unwrap()
            .unwrap();
        assert_eq!(session.workspace_id.as_ref(), Some(&workspace.id));
        assert_eq!(session.project_id, workspace.project_id);
        assert_eq!(workspace.directory.as_ref(), Some(&session.directory));
        assert_eq!(session.directory.as_str(), worktree.to_str());
        assert_eq!(workspace.branch.unwrap().as_str(), Some("fixture-branch"));
        let message = snap
            .get::<ycoding_core::ycoding_store::session::MessageTable>(&get_key(
                "msg_fixture_attachment",
            ))
            .unwrap()
            .unwrap();
        let ycoding_core::ycoding_schema::session_message::Info::User(message) =
            message.info().unwrap()
        else {
            panic!("expected persisted user attachment")
        };
        let files = message.files.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            attachments(&file).read(&files[0].content).unwrap(),
            ATTACHMENT
        );
        drop(snap);
        store.shutdown().unwrap();
        assert_eq!(fs::read(&preserved).unwrap(), before);
    }
}

#[test]
fn missing_primary_with_native_backups_refuses_fresh_initialization() {
    let directory = Directory::new();
    let file = directory.0.join("missing.redb");
    let backup = file.with_file_name("missing.redb.pre-upgrade-v6-backup");
    fs::write(&backup, b"retained fixture").unwrap();
    let output = directory
        .isolated("test-v1", "latest")
        .env("YCODING_DB", &file)
        .args(["--stdio", "--port", "0"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("primary store is missing"));
    assert!(!file.exists());
    assert_eq!(fs::read(&backup).unwrap(), b"retained fixture");
}

#[test]
fn interrupted_backup_with_different_rows_keeps_primary_backup_and_evidence() {
    let directory = Directory::new();
    let file = directory.0.join("synthetic.redb");
    seed(&file, &directory.0);
    let backup = backup::path(&file);
    let original = pre_upgrade_copy(&file);
    fs::copy(&backup, &original).unwrap();
    let db = redb::Database::open(&original).unwrap();
    let tx = db.begin_write().unwrap();
    tx.open_table(redb::TableDefinition::<&[u8], &[u8]>::new("session"))
        .unwrap()
        .remove(tuple_key(&[KeyPart::String(&"ses_fixture".into())]).as_slice())
        .unwrap()
        .unwrap();
    tx.commit().unwrap();
    drop(db);
    interrupt(&backup);
    let paths = [&file, &backup, &original];
    let before = paths.map(|p| fs::read(p).unwrap());
    let output = directory
        .isolated("test-v1", "latest")
        .env("YCODING_DB", &file)
        .args(["--stdio", "--port", "0"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("mismatch"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(paths.map(|p| fs::read(p).unwrap()), before);
}

#[test]
fn a_database_owner_receives_an_actionable_diagnostic() {
    let directory = Directory::new();
    let file = directory.0.join("owned.redb");
    let store = Store::initialize(
        &file,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([12; 16], 1),
    )
    .unwrap();
    let output = directory
        .isolated("test-v1", "latest")
        .env("YCODING_DB", &file)
        .args(["--stdio", "--port", "0"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Stop its owner"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    store.shutdown().unwrap();
}

#[cfg(unix)]
#[test]
fn over_budget_upgrade_preserves_source_and_reports_the_family_limit() {
    use std::os::unix::fs::MetadataExt;
    let directory = Directory::new();
    let file = directory.0.join("synthetic.redb");
    seed(&file, &directory.0);
    let backup = backup::path(&file);
    let marker = backup::marker(&file);
    let source = [&file, &backup, &marker];
    let before = source.map(|path| fs::read(path).unwrap());
    let ballast =
        fs::File::create_new(directory.0.join("synthetic.redb.tmp-capacity-fixture")).unwrap();
    ballast.set_len(1024 * 1024).unwrap();
    assert!(ballast.metadata().unwrap().blocks() * 512 < 1024 * 1024);
    ballast.set_len(64u64 << 30).unwrap();
    let output = directory
        .isolated("test-v1", "latest")
        .env("YCODING_DB", &file)
        .args(["--stdio", "--port", "0"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("64 GiB"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(source.map(|path| fs::read(path).unwrap()), before);
    assert_eq!(ballast.metadata().unwrap().len(), 64u64 << 30);
}

#[test]
fn migrated_backup_must_prove_unchanged_prepared_usage_rows() {
    use ycoding_core::ycoding_store::usage_cells::{Backfill, BackfillTable};
    let directory = Directory::new();
    let file = directory.0.join("synthetic.redb");
    seed(&file, &directory.0);
    let run = || {
        directory
            .isolated("test-v1", "latest")
            .env("YCODING_DB", &file)
            .args(["--stdio", "--port", "0"])
            .output()
            .unwrap()
    };
    let upgraded = run();
    assert!(
        upgraded.status.success(),
        "{}",
        String::from_utf8_lossy(&upgraded.stderr)
    );
    let original = pre_upgrade_copy(&file);
    let fixture = Store::open(&original, Options::core(), previous()).unwrap();
    fixture
        .submit(|tx| {
            tx.put::<BackfillTable>(&Backfill {
                family: "backend".into(),
                after: None,
                complete: 1,
            })
        })
        .unwrap()
        .wait()
        .unwrap();
    fixture.shutdown().unwrap();
    let backup = backup::path(&file);
    let paths = [&file, &backup, &original];
    let before = paths.map(|p| fs::read(p).unwrap());
    let output = run();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("differs from its pre-upgrade copy"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(paths.map(|p| fs::read(p).unwrap()), before);
}
