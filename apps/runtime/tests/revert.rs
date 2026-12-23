mod support;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use support::{wire::*, *};
use ycoding_core::platform::git;
use ycoding_core::session::{revert::Snapshots, snapshot::GitSnapshots};
use ycoding_protocol::v5;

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

fn assistant(range: Option<&str>) -> String {
    format!(
        r#"{{"time":{{"created":1}},"agent":"build","model":{{"providerID":"local","id":"test"}},"content":[]{}}}"#,
        range.map_or(String::new(), |range| format!(r#","snapshot":{range}"#))
    )
}

fn stage(session: &str, message: &str, files: Option<bool>) -> v5::SessionRevertStageRequest {
    v5::SessionRevertStageRequest {
        params: v5::SessionRevertStageRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionRevertStageRequestPayload {
            message_id: text(message),
            files,
            staged: None,
        },
    }
}

#[compio::test]
async fn staging_restores_the_project_files_and_clearing_puts_them_back() {
    bounded(async {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("runtime-revert-{}", std::process::id()));
        let repository = root.join("project");
        fs::create_dir_all(&repository).unwrap();
        let repository = fs::canonicalize(repository).unwrap();
        git(&repository, &["init", "-q"]);
        fs::write(repository.join("a.txt"), "one").unwrap();
        git(&repository, &["add", "."]);
        git(&repository, &["commit", "-q", "-m", "initial"]);
        let path = repository.to_str().unwrap();
        insert_project("prj_revert", path).await;
        insert_session_of("prj_revert", "ses_revert", path, None).await;
        let before = GitSnapshots::new(
            Arc::new(git::Service::new(16 * 1024 * 1024)),
            snapshot_data(),
            "prj_revert".into(),
            repository.clone(),
            repository.clone(),
            true,
        )
        .capture()
        .expect("the project is snapshotted before the agent edits it");
        fs::write(repository.join("a.txt"), "two").unwrap();
        insert_message(
            "ses_revert",
            "msg_rv_boundary",
            "assistant",
            1,
            &assistant(None),
        )
        .await;
        insert_message(
            "ses_revert",
            "msg_rv_later",
            "assistant",
            2,
            &assistant(Some(&format!(
                r#"{{"start":"{}","files":["a.txt"]}}"#,
                before.as_lossless().to_utf8().unwrap()
            ))),
        )
        .await;

        let (server, mut client) = open().await;
        let scope = session_scope("ses_revert");
        let staged: v5::SessionRevertStageResult = ask(
            &mut client,
            "session.revert.stage",
            scope.clone(),
            stage("ses_revert", "msg_rv_boundary", None),
        )
        .await;
        assert_eq!(units(&staged.data.message_id), "msg_rv_boundary");
        assert!(staged.data.snapshot.is_some());
        let diffs = staged.data.files.as_ref().expect("file diffs are reported");
        assert_eq!(diffs.items.len(), 1);
        assert_eq!(units(&diffs.items[0].file), "a.txt");
        assert_eq!(fs::read_to_string(repository.join("a.txt")).unwrap(), "one");

        let get = || v5::SessionGetRequest {
            params: v5::SessionGetRequestParams {
                session_id: text("ses_revert"),
            },
        };
        let staged_session: v5::SessionGetResult =
            ask(&mut client, "session.get", scope.clone(), get()).await;
        assert_eq!(
            units(&staged_session.data.revert.unwrap().message_id),
            "msg_rv_boundary"
        );

        let missing: v5::MessageNotFoundError = refuse(
            &mut client,
            "session.revert.stage",
            scope.clone(),
            stage("ses_revert", "msg_rv_missing", None),
        )
        .await;
        assert_eq!(units(&missing.message_id), "msg_rv_missing");
        let unknown: v5::SessionNotFoundError = refuse(
            &mut client,
            "session.revert.stage",
            session_scope("ses_revert_missing"),
            stage("ses_revert_missing", "msg_rv_boundary", None),
        )
        .await;
        assert_eq!(units(&unknown.session_id), "ses_revert_missing");
        let _: v5::SessionRevertClearResult = ask(
            &mut client,
            "session.revert.clear",
            scope.clone(),
            v5::SessionRevertClearRequest {
                params: v5::SessionRevertClearRequestParams {
                    session_id: text("ses_revert"),
                },
                payload: None,
            },
        )
        .await;
        assert_eq!(fs::read_to_string(repository.join("a.txt")).unwrap(), "two");
        let cleared_session: v5::SessionGetResult =
            ask(&mut client, "session.get", scope.clone(), get()).await;
        assert!(cleared_session.data.revert.is_none());

        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}

struct Checkouts {
    root: PathBuf,
    main: PathBuf,
    linked: PathBuf,
    project: String,
}

fn checkouts(name: &str) -> Checkouts {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("runtime-{name}-{}", std::process::id()));
    fs::create_dir_all(root.join("main")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let (main, linked) = (root.join("main"), root.join("linked"));
    git(&main, &["init", "-q"]);
    fs::write(main.join("a.txt"), "one").unwrap();
    fs::write(main.join("name"), format!("{name}-{}", std::process::id())).unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "initial"]);
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            linked.to_str().unwrap(),
        ],
    );
    let head = Command::new("git")
        .args(["rev-list", "--max-parents=0", "HEAD"])
        .current_dir(&main)
        .output()
        .unwrap();
    Checkouts {
        root,
        main,
        linked,
        project: String::from_utf8(head.stdout).unwrap().trim().to_owned(),
    }
}

async fn loaded_project_directory(session: &str) -> PathBuf {
    let id = ycoding_core::ycoding_schema::session::Id::new(session).unwrap();
    ycoding_core::exec::spawn_blocking(move || {
        let Ok((_, services)) = world().core.locations.session(&id) else {
            panic!("the Location did not load");
        };
        PathBuf::from(
            services
                .info
                .project
                .directory
                .as_lossless()
                .to_utf8()
                .unwrap(),
        )
    })
    .await
    .unwrap()
}

#[compio::test]
async fn a_location_loaded_from_its_session_has_the_checkout_that_holds_it() {
    bounded(async {
        let checkouts = checkouts("checkout-of-session");
        let nested = checkouts.main.join("nested");
        fs::create_dir_all(&nested).unwrap();
        git(&nested, &["init", "-q"]);
        let main = checkouts.main.to_str().unwrap();
        insert_project(&checkouts.project, main).await;
        insert_project("prj_recorded_before", main).await;
        let older = checkouts.root.join("older");
        git(
            &checkouts.main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "older",
                older.to_str().unwrap(),
            ],
        );
        for (project, session, directory) in [
            (checkouts.project.as_str(), "ses_in_main", &checkouts.main),
            (
                checkouts.project.as_str(),
                "ses_in_linked",
                &checkouts.linked,
            ),
            ("prj_recorded_before", "ses_before_remote", &older),
            ("prj_recorded_before", "ses_in_nested", &nested),
        ] {
            insert_session_of(project, session, directory.to_str().unwrap(), None).await;
        }

        assert_eq!(
            loaded_project_directory("ses_in_linked").await,
            checkouts.linked
        );
        assert_eq!(
            loaded_project_directory("ses_in_main").await,
            checkouts.main
        );
        assert_eq!(loaded_project_directory("ses_before_remote").await, older);
        assert_eq!(
            loaded_project_directory("ses_in_nested").await,
            checkouts.main
        );
        fs::remove_dir_all(checkouts.root).unwrap();
    })
    .await;
}

#[compio::test]
async fn after_a_restart_undo_restores_the_linked_worktree_of_the_session() {
    bounded(async {
        let checkouts = checkouts("linked-undo");
        let (main, linked) = (&checkouts.main, &checkouts.linked);
        insert_project(&checkouts.project, main.to_str().unwrap()).await;
        insert_session_of(
            &checkouts.project,
            "ses_linked_undo",
            linked.to_str().unwrap(),
            None,
        )
        .await;
        let before = GitSnapshots::new(
            Arc::new(git::Service::new(16 * 1024 * 1024)),
            snapshot_data(),
            checkouts.project.clone(),
            linked.clone(),
            linked.clone(),
            true,
        )
        .capture()
        .expect("the linked worktree is snapshotted before the agent edits it");
        fs::write(linked.join("a.txt"), "two").unwrap();
        fs::write(main.join("a.txt"), "other work").unwrap();
        insert_message(
            "ses_linked_undo",
            "msg_lu_boundary",
            "assistant",
            1,
            &assistant(None),
        )
        .await;
        insert_message(
            "ses_linked_undo",
            "msg_lu_later",
            "assistant",
            2,
            &assistant(Some(&format!(
                r#"{{"start":"{}","files":["a.txt"]}}"#,
                before.as_lossless().to_utf8().unwrap()
            ))),
        )
        .await;

        let (server, mut client) = open().await;
        let staged: v5::SessionRevertStageResult = ask(
            &mut client,
            "session.revert.stage",
            session_scope("ses_linked_undo"),
            stage("ses_linked_undo", "msg_lu_boundary", None),
        )
        .await;

        let diffs = staged.data.files.as_ref().expect("file diffs are reported");
        assert_eq!(diffs.items.len(), 1);
        assert_eq!(fs::read_to_string(linked.join("a.txt")).unwrap(), "one");
        assert_eq!(
            fs::read_to_string(main.join("a.txt")).unwrap(),
            "other work"
        );
        server.shutdown().await.unwrap();
        fs::remove_dir_all(checkouts.root).unwrap();
    })
    .await;
}

#[compio::test]
async fn repositories_without_a_commit_keep_their_own_folder_and_undo() {
    bounded(async {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("runtime-uncommitted-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let [first, second, third] = ["first", "second", "third"].map(|name| {
            let repository = root.join(name);
            fs::create_dir_all(&repository).unwrap();
            git(&repository, &["init", "-q"]);
            fs::write(repository.join("a.txt"), "one").unwrap();
            repository
        });
        git(&third, &["add", "."]);
        git(&third, &["commit", "-q", "-m", "initial"]);
        insert_project("global", first.to_str().unwrap()).await;
        insert_session_of("global", "ses_uncommitted", second.to_str().unwrap(), None).await;
        insert_session_of("global", "ses_first_commit", third.to_str().unwrap(), None).await;

        assert_eq!(loaded_project_directory("ses_uncommitted").await, second);
        assert_eq!(loaded_project_directory("ses_first_commit").await, third);

        let before = GitSnapshots::new(
            Arc::new(git::Service::new(16 * 1024 * 1024)),
            snapshot_data(),
            "global".into(),
            second.clone(),
            second.clone(),
            true,
        )
        .capture()
        .expect("a repository without a commit is snapshotted");
        fs::write(second.join("a.txt"), "two").unwrap();
        fs::write(first.join("a.txt"), "another project").unwrap();
        insert_message(
            "ses_uncommitted",
            "msg_un_boundary",
            "assistant",
            1,
            &assistant(None),
        )
        .await;
        insert_message(
            "ses_uncommitted",
            "msg_un_later",
            "assistant",
            2,
            &assistant(Some(&format!(
                r#"{{"start":"{}","files":["a.txt"]}}"#,
                before.as_lossless().to_utf8().unwrap()
            ))),
        )
        .await;

        let (server, mut client) = open().await;
        let _: v5::SessionRevertStageResult = ask(
            &mut client,
            "session.revert.stage",
            session_scope("ses_uncommitted"),
            stage("ses_uncommitted", "msg_un_boundary", None),
        )
        .await;

        assert_eq!(fs::read_to_string(second.join("a.txt")).unwrap(), "one");
        assert_eq!(
            fs::read_to_string(first.join("a.txt")).unwrap(),
            "another project"
        );
        server.shutdown().await.unwrap();
        fs::remove_dir_all(root).unwrap();
    })
    .await;
}
