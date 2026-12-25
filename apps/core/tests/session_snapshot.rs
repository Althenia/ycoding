use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_core::{
    platform::git::Service as Git,
    session::{
        revert::{self, Snapshots},
        snapshot::{GitSnapshots, snapshot_directory},
        store::Service,
    },
};
use ycoding_schema::{
    file_diff::Status, parse_json, schema::RelativePath, session, session_message,
};
use ycoding_store::session::{Message, MessageTable};

#[path = "session_support/mod.rs"]
mod support;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        Self::under(Path::new(env!("CARGO_TARGET_TMPDIR")))
    }

    fn outside_any_repository() -> Self {
        Self::under(&std::env::temp_dir())
    }

    fn under(parent: &Path) -> Self {
        let root = parent.join(format!(
            "snapshot-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        Self(fs::canonicalize(root).unwrap())
    }

    fn write(&self, name: &str, content: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }

    fn project(&self) -> PathBuf {
        self.0.join("project")
    }

    fn data(&self) -> PathBuf {
        self.0.join("data")
    }

    fn snapshots(&self, directory: &Path, enabled: bool) -> GitSnapshots {
        GitSnapshots::new(
            Arc::new(Git::new(16 * 1024 * 1024)),
            self.data(),
            "prj_one".into(),
            directory.into(),
            directory.into(),
            enabled,
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn git(directory: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "user.email=test@ycoding.test",
        ])
        .args(["-c", "user.name=Test", "-c", "commit.gpgsign=false"])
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

fn relative(value: &str) -> RelativePath {
    RelativePath::new(value).unwrap()
}

#[test]
fn captures_a_location_scope_then_diffs_and_restores_only_selected_paths() {
    let fixture = Fixture::new();
    fixture.write("project/scope/tracked.txt", "one\n");
    fixture.write("project/outside.txt", "outside\n");
    git(&fixture.project(), &["init"]);
    git(&fixture.project(), &["add", "."]);
    let snapshots = fixture.snapshots(&fixture.project().join("scope"), true);

    let before = snapshots.capture().unwrap();
    fixture.write("project/scope/tracked.txt", "two\n");
    fixture.write("project/scope/added.txt", "added\n");
    fixture.write("project/outside.txt", "changed outside\n");
    let after = snapshots.capture().unwrap();

    assert_eq!(
        snapshots.files(&before, &after).unwrap(),
        vec![relative("scope/added.txt"), relative("scope/tracked.txt")]
    );

    let diffs = snapshots
        .diff(
            &before,
            &after,
            &[relative("scope/added.txt"), relative("scope/tracked.txt")],
        )
        .unwrap();
    assert_eq!(
        diffs
            .iter()
            .map(|diff| (diff.file.to_utf8().unwrap(), diff.status))
            .collect::<Vec<_>>(),
        [
            ("scope/added.txt".to_string(), Status::Added),
            ("scope/tracked.txt".to_string(), Status::Modified),
        ]
    );
    let unchanged = snapshots
        .diff(&before, &after, &[relative("outside.txt")])
        .unwrap();
    assert_eq!(unchanged.len(), 1);
    assert_eq!(unchanged[0].additions.get(), 0);
    assert_eq!(unchanged[0].deletions.get(), 0);
    assert_eq!(unchanged[0].status, Status::Modified);
    assert!(snapshots.diff(&before, &after, &[]).unwrap().is_empty());

    snapshots
        .restore(&[(relative("scope/tracked.txt"), before)])
        .unwrap();
    assert_eq!(fixture.read("project/scope/tracked.txt"), "one\n");
    assert_eq!(fixture.read("project/scope/added.txt"), "added\n");
    assert_eq!(fixture.read("project/outside.txt"), "changed outside\n");
}

#[test]
fn restoring_a_path_absent_from_its_tree_removes_the_file() {
    let fixture = Fixture::new();
    fixture.write("project/tracked.txt", "one\n");
    git(&fixture.project(), &["init"]);
    let snapshots = fixture.snapshots(&fixture.project(), true);
    let before = snapshots.capture().unwrap();
    fixture.write("project/created.txt", "new\n");

    snapshots
        .restore(&[(relative("created.txt"), before)])
        .unwrap();

    assert!(!fixture.project().join("created.txt").exists());
    assert_eq!(fixture.read("project/tracked.txt"), "one\n");
}

#[test]
fn restore_rejects_paths_outside_the_project() {
    let fixture = Fixture::new();
    fixture.write("project/tracked.txt", "one\n");
    fixture.write("escape.txt", "keep\n");
    git(&fixture.project(), &["init"]);
    let snapshots = fixture.snapshots(&fixture.project(), true);
    let before = snapshots.capture().unwrap();

    let result = snapshots.restore(&[(relative("../escape.txt"), before)]);

    assert_eq!(result.unwrap_err().operation, "restore");
    assert_eq!(fixture.read("escape.txt"), "keep\n");
}

#[test]
fn capture_outside_git_is_unavailable_and_restore_reports_the_failure() {
    let outside = Fixture::outside_any_repository();
    outside.write("project/file.txt", "one\n");
    let snapshots = GitSnapshots::new(
        Arc::new(Git::new(16 * 1024 * 1024)),
        outside.data(),
        "prj_one".into(),
        outside.project(),
        outside.project(),
        true,
    );

    assert!(snapshots.capture().is_none());
    let failure = snapshots
        .restore(&[(
            relative("file.txt"),
            ycoding_schema::snapshot::Id::new("0".repeat(40)).unwrap(),
        )])
        .unwrap_err();
    assert_eq!(failure.message, "Project is not a Git repository");
}

#[test]
fn git_init_in_the_session_folder_is_captured_without_a_restart() {
    let outside = Fixture::outside_any_repository();
    outside.write("project/file.txt", "one\n");
    let snapshots = GitSnapshots::new(
        Arc::new(Git::new(16 * 1024 * 1024)),
        outside.data(),
        "global".into(),
        "/".into(),
        outside.project(),
        true,
    );
    assert!(snapshots.capture().is_none());
    assert_eq!(
        snapshots.unavailable().as_deref(),
        Some("the folder is not a Git repository")
    );

    git(&outside.project(), &["init"]);
    let before = snapshots.capture().expect("a snapshot after git init");
    outside.write("project/file.txt", "two\n");
    snapshots
        .restore(&[(relative("file.txt"), before)])
        .unwrap();

    assert_eq!(outside.read("project/file.txt"), "one\n");
    assert_eq!(snapshots.unavailable(), None);
}

#[test]
fn disabled_snapshots_capture_nothing_and_refuse_restore() {
    let fixture = Fixture::new();
    fixture.write("project/file.txt", "one\n");
    git(&fixture.project(), &["init"]);
    let snapshots = fixture.snapshots(&fixture.project(), false);

    assert!(snapshots.capture().is_none());
    let failure = snapshots.restore(&[]).unwrap_err();
    assert_eq!(failure.message, "Snapshots are disabled");
    assert!(!fixture.data().join("snapshot").exists());
}

#[test]
fn creates_the_snapshot_repository_lazily_per_canonical_worktree() {
    let fixture = Fixture::new();
    fixture.write("project/tracked.txt", "main\n");
    git(&fixture.project(), &["init"]);
    git(&fixture.project(), &["add", "."]);
    git(&fixture.project(), &["commit", "-m", "initial"]);
    let linked = fixture.0.join("linked");
    git(
        &fixture.project(),
        &["worktree", "add", "--detach", linked.to_str().unwrap()],
    );

    let project = fixture.snapshots(&fixture.project(), true);
    let other = fixture.snapshots(&linked, true);
    assert!(!fixture.data().join("snapshot").exists());

    assert!(project.capture().is_some());
    assert!(other.capture().is_some());
    for worktree in [fixture.project(), linked] {
        assert!(
            snapshot_directory(&fixture.data(), "prj_one", &worktree)
                .join("HEAD")
                .exists()
        );
    }
    assert_ne!(
        snapshot_directory(&fixture.data(), "prj_one", &fixture.project()),
        snapshot_directory(&fixture.data(), "prj_one", &fixture.0.join("linked"))
    );
}

#[test]
fn diff_omits_files_the_source_repository_ignores() {
    let fixture = Fixture::new();
    fixture.write("project/.gitignore", "*.log\n");
    fixture.write("project/build.log", "first\n");
    fixture.write("project/kept.txt", "first\n");
    git(&fixture.project(), &["init"]);
    git(&fixture.project(), &["add", "."]);
    git(&fixture.project(), &["add", "-f", "build.log"]);
    let snapshots = fixture.snapshots(&fixture.project(), true);
    let before = snapshots.capture().unwrap();
    fixture.write("project/build.log", "second\n");
    fixture.write("project/kept.txt", "second\n");
    let after = snapshots.capture().unwrap();

    let diffs = snapshots
        .diff(
            &before,
            &after,
            &[relative("build.log"), relative("kept.txt")],
        )
        .unwrap();

    assert_eq!(
        diffs
            .iter()
            .map(|diff| diff.file.to_utf8().unwrap())
            .collect::<Vec<_>>(),
        ["kept.txt"]
    );
}

fn assistant_after_boundary(session: &str, id: &str, seq: i64, start: &str, file: &str) -> Message {
    Message {
        id: id.into(),
        session_id: session.into(),
        type_: "assistant".into(),
        seq,
        time_created: 1,
        time_updated: 1,
        data: parse_json(&format!(
            r#"{{"time":{{"created":1}},"agent":"build","model":{{"providerID":"local","id":"test"}},"content":[],"snapshot":{{"start":"{start}","files":["{file}"]}}}}"#
        ))
        .unwrap(),
    }
}

#[compio::test]
async fn revert_stage_and_clear_move_real_files_between_snapshots() {
    let fixture = Fixture::new();
    fixture.write("project/tracked.txt", "one\n");
    git(&fixture.project(), &["init"]);
    git(&fixture.project(), &["add", "."]);
    let snapshots = fixture.snapshots(&fixture.project(), true);
    let start = snapshots.capture().unwrap();
    fixture.write("project/tracked.txt", "two\n");

    let store = support::store();
    let service = Service::new(store.client());
    let start_text = start.as_lossless().to_utf8().unwrap();
    store
        .submit(move |tx| {
            MessageTable::insert(
                tx,
                &Message {
                    id: "msg_boundary".into(),
                    session_id: "ses_one".into(),
                    type_: "user".into(),
                    seq: 1,
                    time_created: 1,
                    time_updated: 1,
                    data: parse_json(r#"{"text":"boundary","time":{"created":1}}"#).unwrap(),
                },
            )?;
            MessageTable::insert(
                tx,
                &assistant_after_boundary("ses_one", "msg_work", 2, &start_text, "tracked.txt"),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let session = session::Id::new("ses_one").unwrap();

    let staged = revert::stage(
        &service,
        &snapshots,
        &service.get(&session).unwrap().unwrap(),
        &session_message::Id::new("msg_boundary").unwrap(),
        true,
        50,
    )
    .await
    .unwrap();

    assert_eq!(fixture.read("project/tracked.txt"), "one\n");
    let files = staged.files.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file.to_utf8().unwrap(), "tracked.txt");
    assert_eq!(files[0].status, Status::Modified);
    assert!(files[0].patch.to_utf8().unwrap().contains("-two"));

    revert::clear(
        &service,
        &snapshots,
        &service.get(&session).unwrap().unwrap(),
        60,
    )
    .await
    .unwrap();

    assert_eq!(fixture.read("project/tracked.txt"), "two\n");
    assert!(service.get(&session).unwrap().unwrap().revert.is_none());
}

#[compio::test]
#[ignore = "manual staged transcript benchmark"]
async fn staged_transcript_benchmark() {
    use std::{future::Future, time::Instant};
    use ycoding_core::generation_activity;
    use ycoding_store::session::reserve_sequence;

    const SAMPLES: usize = 30;
    const MESSAGES: usize = 200;
    const TEXT_BYTES: usize = 10_000;
    let store = support::store();
    let payload = "word ".repeat(TEXT_BYTES / 5);
    let data = parse_json(&format!(r#"{{"text":"{payload}","time":{{"created":1}}}}"#)).unwrap();
    store
        .submit(move |tx| {
            for session in ["ses_one", "ses_two"] {
                reserve_sequence(tx, &session.into(), MESSAGES as i64)?;
                for seq in 1..=MESSAGES {
                    MessageTable::insert(
                        tx,
                        &Message {
                            id: format!("msg_{session}_{seq:04}").into(),
                            session_id: session.into(),
                            type_: "synthetic".into(),
                            seq: seq as i64,
                            time_created: seq as i64,
                            time_updated: seq as i64,
                            data: data.clone(),
                        },
                    )?;
                }
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let activity = generation_activity::Service::new(0, 0);
    let ids = [
        session::Id::new("ses_one").unwrap(),
        session::Id::new("ses_two").unwrap(),
    ];
    fn report(name: &str, values: &mut [f64]) {
        values.sort_by(f64::total_cmp);
        println!(
            "{name}: n={} p50_ms={:.3} p95_ms={:.3} max_ms={:.3}",
            values.len(),
            values[values.len() / 2],
            values[(values.len() * 95).div_ceil(100) - 1],
            values[values.len() - 1]
        );
    }
    println!(
        "input: sessions=2 messages_per_session={MESSAGES} text_bytes_per_session={} approximate_tokens_per_session={} heuristic_bytes_per_token=4 samples={SAMPLES}",
        MESSAGES * TEXT_BYTES,
        MESSAGES * TEXT_BYTES / 4
    );
    for (name, limit) in [("open_small", 10), ("open_default", 100)] {
        let mut values = Vec::new();
        for sample in 0..SAMPLES {
            let service = Service::new(store.client());
            let start = Instant::now();
            let snapshot = service
                .snapshot_staged_async(&ids[sample % ids.len()], limit, None, &activity)
                .await
                .unwrap();
            assert_eq!(snapshot.messages.len(), limit);
            values.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        report(name, &mut values);
    }
    let service = Service::new(store.client());
    for id in &ids {
        service
            .snapshot_staged_async(id, 100, None, &activity)
            .await
            .unwrap();
    }
    for (name, limit) in [("switch_small", 10), ("switch_default", 100)] {
        let mut values = Vec::new();
        for sample in 0..SAMPLES {
            let id = &ids[sample % ids.len()];
            let start = Instant::now();
            let snapshot = service
                .snapshot_staged_async(id, limit, None, &activity)
                .await
                .unwrap();
            assert_eq!(snapshot.messages.len(), limit);
            values.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        report(name, &mut values);
    }
    for (name, limit) in [("dirty_small", 10), ("dirty_default", 100)] {
        let mut values = Vec::new();
        let mut updates = Vec::new();
        for sample in 0..SAMPLES {
            let session = if sample % 2 == 0 {
                "ses_one"
            } else {
                "ses_two"
            };
            let start = Instant::now();
            store
                .submit(move |tx| {
                    let message = Message {
                        id: format!("msg_{session}_{MESSAGES:04}").into(),
                        session_id: session.into(),
                        type_: "synthetic".into(),
                        seq: MESSAGES as i64,
                        time_created: MESSAGES as i64,
                        time_updated: sample as i64 + 1001,
                        data: parse_json(&format!(
                            r#"{{"text":"{}","time":{{"created":1}}}}"#,
                            "word ".repeat(TEXT_BYTES / 5)
                        ))
                        .unwrap(),
                    };
                    MessageTable::put(tx, &message)
                })
                .unwrap()
                .await
                .unwrap();
            updates.push(start.elapsed().as_secs_f64() * 1000.0);
            let start = Instant::now();
            let snapshot = service
                .snapshot_staged_async(&ids[sample % 2], limit, None, &activity)
                .await
                .unwrap();
            assert_eq!(snapshot.messages.len(), limit);
            values.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        report(name, &mut values);
        report(&format!("{name}_update"), &mut updates);
    }
    let mut values = Vec::new();
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let (one, two) = futures_util::future::join(
            service.snapshot_staged_async(&ids[0], 100, None, &activity),
            service.snapshot_staged_async(&ids[1], 100, None, &activity),
        )
        .await;
        assert_eq!(one.unwrap().messages.len(), 100);
        assert_eq!(two.unwrap().messages.len(), 100);
        values.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    report("concurrent_default_pair", &mut values);

    let mut concurrent_reads = Vec::new();
    let mut concurrent_updates = Vec::new();
    for sample in 0..SAMPLES {
        let expected = format!("updated-{sample} {}", "word ".repeat(TEXT_BYTES / 5));
        let text = expected.clone();
        let sequence = MESSAGES as i64 + sample as i64 + 1;
        let (entered_tx, entered_rx) = async_channel::bounded(1);
        let (polled_tx, polled_rx) = async_channel::bounded(1);
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let update_start = Instant::now();
        let receipt = store
            .submit(move |tx| {
                MessageTable::put(
                    tx,
                    &Message {
                        id: format!("msg_ses_one_{MESSAGES:04}").into(),
                        session_id: "ses_one".into(),
                        type_: "synthetic".into(),
                        seq: MESSAGES as i64,
                        time_created: MESSAGES as i64,
                        time_updated: sequence,
                        data: parse_json(&format!(r#"{{"text":"{text}","time":{{"created":1}}}}"#))
                            .unwrap(),
                    },
                )?;
                reserve_sequence(tx, &"ses_one".into(), sequence)?;
                entered_tx.try_send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
            .unwrap();
        entered_rx.recv().await.unwrap();
        let read_start = Instant::now();
        let mut read = Box::pin(service.snapshot_staged_async(&ids[1], 100, None, &activity));
        let (hot, ()) = futures_util::future::join(
            futures_util::future::poll_fn(|cx| {
                let _ = polled_tx.try_send(());
                read.as_mut().poll(cx)
            }),
            async {
                polled_rx.recv().await.unwrap();
                release_tx.send(()).unwrap();
            },
        )
        .await;
        concurrent_reads.push(read_start.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(hot.unwrap().messages.len(), 100);
        receipt.await.unwrap();
        concurrent_updates.push(update_start.elapsed().as_secs_f64() * 1000.0);
        let updated = service
            .snapshot_staged_async(&ids[0], 100, None, &activity)
            .await
            .unwrap();
        assert_eq!(updated.watermark, Some(sequence));
        assert!(updated.messages.iter().any(|message| matches!(message.as_ref(),
            session_message::Info::Synthetic(row) if row.text.as_str() == Some(expected.as_str())
        )));
    }
    report(
        "hot_unrelated_read_during_large_write",
        &mut concurrent_reads,
    );
    report("large_write_with_hot_read", &mut concurrent_updates);
    let metrics = store.client().storage_metrics().unwrap();
    println!(
        "in_memory_storage: physical_bytes={} logical_live_bytes={} index_bytes={} active_snapshots={} committed_writes={}",
        metrics.physical_bytes,
        metrics.logical_live_bytes,
        metrics.index_bytes,
        metrics.active_snapshots,
        metrics.committed_writes
    );
    drop(service);
    store.shutdown().unwrap();

    let fixture = Fixture::new();
    let path = fixture.0.join("benchmark.redb");
    let catalog = ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core);
    let file_store = ycoding_store::Store::initialize(
        &path,
        ycoding_store::Options::core(),
        catalog,
        ycoding_store::Metadata::new([73; 16], 1),
    )
    .unwrap();
    file_store
        .submit(|tx| {
            ycoding_store::project::ProjectTable::insert(
                tx,
                &ycoding_store::project::Project {
                    id: "prj_one".into(),
                    worktree: "/project".into(),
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
            ycoding_store::session::SessionTable::insert(tx, &support::record("ses_one"))?;
            reserve_sequence(tx, &"ses_one".into(), MESSAGES as i64)?;
            let text = "word ".repeat(TEXT_BYTES / 5);
            let data =
                parse_json(&format!(r#"{{"text":"{text}","time":{{"created":1}}}}"#)).unwrap();
            for seq in 1..=MESSAGES {
                MessageTable::insert(
                    tx,
                    &Message {
                        id: format!("msg_ses_one_{seq:04}").into(),
                        session_id: "ses_one".into(),
                        type_: "synthetic".into(),
                        seq: seq as i64,
                        time_created: seq as i64,
                        time_updated: seq as i64,
                        data: data.clone(),
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    file_store.shutdown().unwrap();
    let file_bytes = fs::metadata(&path).unwrap().len();
    let reopen_start = Instant::now();
    let file_store =
        ycoding_store::Store::open(&path, ycoding_store::Options::core(), catalog).unwrap();
    let reopen_ms = reopen_start.elapsed().as_secs_f64() * 1000.0;
    let file_service = Service::new(file_store.client());
    let open_start = Instant::now();
    let reopened = file_service
        .snapshot_staged_async(&ids[0], 100, None, &activity)
        .await
        .unwrap();
    let open_ms = open_start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(reopened.messages.len(), 100);
    assert_eq!(reopened.watermark, Some(MESSAGES as i64));
    let metrics = file_store.client().storage_metrics().unwrap();
    println!(
        "file_reopen: n=1 store_open_ms={reopen_ms:.3} staged_open_ms={open_ms:.3} file_bytes={file_bytes} logical_live_bytes={} index_bytes={} active_snapshots={}",
        metrics.logical_live_bytes, metrics.index_bytes, metrics.active_snapshots
    );
    drop(file_service);
    file_store.shutdown().unwrap();
}

#[path = "session_snapshot/pressure.rs"]
mod pressure;
