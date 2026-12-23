use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_core::{
    platform::git::Service as Git,
    session::{
        revert::{self, Error, Snapshots},
        snapshot::{GitSnapshots, snapshot_directory},
        store::Service,
    },
};
use ycoding_schema::{parse_json, session, session_message, session_revert, stringify_json};
use ycoding_store::{
    Store,
    session::{Message, MessageTable},
};

#[path = "session_support/mod.rs"]
mod support;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Project {
    root: PathBuf,
    enabled: bool,
}

impl Project {
    fn new(format: Option<&str>, enabled: bool) -> Self {
        let root = std::env::temp_dir().join(format!(
            "undo-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("project")).unwrap();
        let project = Self {
            root: fs::canonicalize(root).unwrap(),
            enabled,
        };
        if let Some(format) = format {
            project.git(&["init", "-q", &format!("--object-format={format}")]);
        }
        project
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join("project").join(name)
    }

    fn write(&self, name: &str, content: &str) {
        fs::create_dir_all(self.path(name).parent().unwrap()).unwrap();
        fs::write(self.path(name), content).unwrap();
    }

    fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.path(name)).ok()
    }

    fn git(&self, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.email=t@ycoding.test", "-c", "user.name=T"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.root.join("project"))
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "base"]);
    }

    fn snapshots(&self) -> GitSnapshots {
        GitSnapshots::new(
            Arc::new(Git::new(16 * 1024 * 1024)),
            self.root.join("data"),
            "prj_one".into(),
            self.root.join("project"),
            self.root.join("project"),
            self.enabled,
        )
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct History {
    store: Store,
    service: Service,
    seq: i64,
}

impl History {
    fn new() -> Self {
        let store = support::store();
        let service = Service::new(store.client());
        let mut history = Self {
            store,
            service,
            seq: 0,
        };
        history.put(
            "msg_boundary",
            "user",
            r#"{"text":"go","time":{"created":1}}"#.into(),
        );
        history
    }

    fn put(&mut self, id: &str, type_: &str, data: String) {
        self.seq += 1;
        let (id, type_, seq) = (id.to_owned(), type_.to_owned(), self.seq);
        self.store
            .submit(move |tx| {
                MessageTable::insert(
                    tx,
                    &Message {
                        id: id.into(),
                        session_id: "ses_one".into(),
                        type_: type_.into(),
                        seq,
                        time_created: 1,
                        time_updated: 1,
                        data: parse_json(&data).unwrap(),
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
    }

    fn turn(
        &mut self,
        snapshots: &GitSnapshots,
        tool: &str,
        reported: &[&str],
        work: impl FnOnce(),
    ) {
        let start = snapshots.capture();
        work();
        let end = snapshots.capture();
        let mut range = Vec::new();
        if let Some(start) = &start {
            range.push(format!(
                r#""start":"{}""#,
                start.as_lossless().to_utf8().unwrap()
            ));
        }
        if let Some(end) = &end {
            range.push(format!(
                r#""end":"{}""#,
                end.as_lossless().to_utf8().unwrap()
            ));
        }
        if let (Some(start), Some(end)) = (&start, &end) {
            let files = snapshots
                .files(start, end)
                .unwrap()
                .iter()
                .map(|file| format!(r#""{}""#, file.as_lossless().to_utf8().unwrap()))
                .collect::<Vec<_>>();
            range.push(format!(r#""files":[{}]"#, files.join(",")));
        }
        let reported = reported
            .iter()
            .map(|file| format!(r#"{{"file":"{file}","patch":""}}"#))
            .collect::<Vec<_>>();
        let id = format!("msg_step{}", self.seq);
        self.put(
            &id,
            "assistant",
            format!(
                r#"{{"time":{{"created":1}},"agent":"build","model":{{"providerID":"local","id":"test"}},"content":[{{"type":"tool","id":"call_{id}","name":"{tool}","state":{{"status":"completed","input":{{}},"content":[],"structured":{{"files":[{}]}}}},"time":{{"created":1}}}}],"snapshot":{{{}}}}}"#,
                reported.join(","),
                range.join(",")
            ),
        );
    }

    async fn undo(&self, snapshots: &GitSnapshots) -> Result<session_revert::Revert, Error> {
        let id = session::Id::new("ses_one").unwrap();
        revert::stage(
            &self.service,
            snapshots,
            &self.service.get(&id).unwrap().unwrap(),
            &session_message::Id::new("msg_boundary").unwrap(),
            true,
            50,
        )
        .await
    }

    async fn redo(&self, snapshots: &GitSnapshots) {
        let id = session::Id::new("ses_one").unwrap();
        revert::clear(
            &self.service,
            snapshots,
            &self.service.get(&id).unwrap().unwrap(),
            60,
        )
        .await
        .unwrap();
    }

    fn staged(&self) -> bool {
        self.service
            .get(&session::Id::new("ses_one").unwrap())
            .unwrap()
            .unwrap()
            .revert
            .is_some()
    }
}

fn restored(revert: &session_revert::Revert) -> Vec<String> {
    let mut files = revert
        .files
        .iter()
        .flatten()
        .map(|file| file.file.to_utf8().unwrap())
        .collect::<Vec<_>>();
    files.sort();
    files
}

fn not_restored(revert: &session_revert::Revert) -> String {
    stringify_json(&ycoding_schema::DomainEncode::encode(revert))
        .split_once(r#","skipped":"#)
        .and_then(|(_, tail)| tail.strip_suffix('}'))
        .unwrap_or("[]")
        .to_owned()
}

#[compio::test]
async fn an_existing_file_too_large_to_save_is_kept_and_named_instead_of_deleted() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.commit();
    project.write("big.bin", &"o".repeat(3 * 1024 * 1024));
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        project.write("big.bin", "new\n");
        project.write("app.txt", "new\n");
    });

    let revert = history.undo(&snapshots).await.unwrap();

    assert_eq!(project.read("big.bin").as_deref(), Some("new\n"));
    assert_eq!(project.read("app.txt").as_deref(), Some("old\n"));
    assert_eq!(restored(&revert), ["app.txt"]);
    assert_eq!(
        not_restored(&revert),
        r#"[{"file":"big.bin","reason":"it existed before the turn but was too large to save (over 2 MiB), so it was kept"}]"#
    );
}

#[compio::test]
async fn files_changed_after_or_between_turns_are_kept_and_named_while_others_are_restored() {
    let project = Project::new(Some("sha1"), true);
    for name in ["after.txt", "between.txt", "plain.txt"] {
        project.write(name, "old\n");
    }
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        for name in ["after.txt", "between.txt", "plain.txt"] {
            project.write(name, "new\n");
        }
    });
    project.write("between.txt", "mine between\n");
    history.turn(&snapshots, "shell", &[], || {
        project.write("plain.txt", "newer\n");
    });
    project.write("after.txt", "mine after\n");

    let revert = history.undo(&snapshots).await.unwrap();

    assert_eq!(project.read("after.txt").as_deref(), Some("mine after\n"));
    assert_eq!(
        project.read("between.txt").as_deref(),
        Some("mine between\n")
    );
    assert_eq!(project.read("plain.txt").as_deref(), Some("old\n"));
    assert_eq!(restored(&revert), ["plain.txt"]);
    assert_eq!(
        not_restored(&revert),
        r#"[{"file":"after.txt","reason":"it was changed after the turn, so it was kept"},{"file":"between.txt","reason":"it was changed after the turn, so it was kept"}]"#
    );

    let again = history.undo(&snapshots).await.unwrap();
    assert_eq!(restored(&again), ["plain.txt"]);
    assert_eq!(not_restored(&again), not_restored(&revert));
    assert_eq!(project.read("after.txt").as_deref(), Some("mine after\n"));
    history.redo(&snapshots).await;
    assert_eq!(project.read("plain.txt").as_deref(), Some("newer\n"));
    assert_eq!(project.read("after.txt").as_deref(), Some("mine after\n"));
}

#[compio::test]
async fn created_modified_and_deleted_files_undo_and_redo_and_a_second_undo_is_harmless() {
    for format in ["sha1", "sha256"] {
        let project = Project::new(Some(format), true);
        project.write("changed.txt", "old\n");
        project.write("removed.txt", "old\n");
        project.commit();
        let snapshots = project.snapshots();
        let mut history = History::new();
        history.turn(&snapshots, "shell", &[], || {
            project.write("changed.txt", "new\n");
            project.write("created.txt", "new\n");
            fs::remove_file(project.path("removed.txt")).unwrap();
        });

        for _ in 0..2 {
            let revert = history.undo(&snapshots).await.unwrap();
            assert_eq!(
                restored(&revert),
                ["changed.txt", "created.txt", "removed.txt"]
            );
            assert_eq!(not_restored(&revert), "[]");
            assert_eq!(project.read("changed.txt").as_deref(), Some("old\n"));
            assert_eq!(project.read("created.txt"), None);
            assert_eq!(project.read("removed.txt").as_deref(), Some("old\n"));
        }
        history.redo(&snapshots).await;
        assert_eq!(project.read("changed.txt").as_deref(), Some("new\n"));
        assert_eq!(project.read("created.txt").as_deref(), Some("new\n"));
        assert_eq!(project.read("removed.txt"), None);
    }
}

#[compio::test]
async fn ignored_and_outside_files_are_named_and_alone_they_leave_no_staged_revert() {
    let project = Project::new(Some("sha1"), true);
    project.write(".gitignore", "out/\n");
    project.write("app.txt", "old\n");
    project.commit();
    project.write("out/gen.txt", "old\n");
    let outside = project.root.join("elsewhere.txt");
    fs::write(&outside, "old\n").unwrap();
    let snapshots = project.snapshots();
    let mut history = History::new();
    let outside_text = outside.to_string_lossy().into_owned();
    history.turn(&snapshots, "write", &["out/gen.txt", &outside_text], || {
        project.write("out/gen.txt", "new\n");
        fs::write(&outside, "new\n").unwrap();
    });

    let refused = history.undo(&snapshots).await.unwrap_err().to_string();

    assert!(refused.starts_with("Nothing was undone. "), "{refused}");
    assert!(
        refused.contains("out/gen.txt (Git ignores it, so it is not saved)"),
        "{refused}"
    );
    assert!(refused.contains("(it is outside the project)"), "{refused}");
    assert!(!history.staged());
    assert_eq!(project.read("out/gen.txt").as_deref(), Some("new\n"));
}

#[compio::test]
async fn without_a_repository_or_with_snapshots_off_undo_is_refused_with_the_reason() {
    for (format, enabled, reason) in [
        (None, true, "the folder is not a Git repository"),
        (Some("sha1"), false, "snapshots are turned off"),
    ] {
        let project = Project::new(format, enabled);
        project.write("app.txt", "old\n");
        if format.is_some() {
            project.commit();
        }
        let snapshots = project.snapshots();
        let mut history = History::new();
        history.turn(&snapshots, "edit", &["app.txt"], || {
            project.write("app.txt", "new\n");
        });

        let edited = history.undo(&snapshots).await.unwrap_err().to_string();
        assert_eq!(
            edited,
            format!("Nothing was undone. Not restored: app.txt ({reason})")
        );

        let mut shell_only = History::new();
        shell_only.turn(&snapshots, "shell", &[], || {});
        let refused = shell_only.undo(&snapshots).await.unwrap_err().to_string();
        assert_eq!(
            refused,
            format!("Undo is not available for this turn: {reason}. Nothing was changed.")
        );
        assert!(!history.staged());
        assert_eq!(project.read("app.txt").as_deref(), Some("new\n"));
    }
}

const FORMAT_CHILD: &str = "YCODING_UNDO_DEFAULT_FORMAT";

#[compio::test]
async fn undo_works_whatever_git_default_object_format_differs_from_the_project() {
    if let Ok(default) = std::env::var(FORMAT_CHILD) {
        let project_format = if default == "sha256" {
            "sha1"
        } else {
            "sha256"
        };
        let project = Project::new(Some(project_format), true);
        project.write("app.txt", "old\n");
        project.commit();
        let stale = snapshot_directory(
            &project.root.join("data"),
            "prj_one",
            &fs::canonicalize(project.root.join("project")).unwrap(),
        );
        project.git(&[
            "init",
            "-q",
            "--bare",
            &format!("--object-format={default}"),
            stale.to_str().unwrap(),
        ]);
        let snapshots = project.snapshots();
        let mut history = History::new();
        history.turn(&snapshots, "edit", &["app.txt"], || {
            project.write("app.txt", "new\n");
        });

        let revert = history.undo(&snapshots).await.unwrap();

        assert_eq!(restored(&revert), ["app.txt"]);
        assert_eq!(project.read("app.txt").as_deref(), Some("old\n"));
        let kept = fs::read_dir(stale.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(&format!(".{default}-1"))
            });
        assert!(kept, "the mismatched repository was not set aside");
        return;
    }
    for default in ["sha256", "sha1"] {
        let config =
            std::env::temp_dir().join(format!("undo-gitconfig-{}-{default}", std::process::id()));
        fs::write(
            &config,
            format!("[init]\n\tdefaultObjectFormat = {default}\n"),
        )
        .unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "undo_works_whatever_git_default_object_format_differs_from_the_project",
                "--exact",
                "--nocapture",
            ])
            .env("GIT_CONFIG_GLOBAL", &config)
            .env(FORMAT_CHILD, default)
            .status()
            .unwrap();
        fs::remove_file(&config).unwrap();
        assert!(status.success(), "default {default}");
    }
}

#[test]
fn a_revert_report_round_trips_through_its_stored_form() {
    let text = r#"{"messageID":"msg_boundary","files":[],"skipped":[{"file":"a","reason":"b"}]}"#;
    let revert = <session_revert::Revert as ycoding_schema::DomainDecode>::decode(
        &parse_json(text).unwrap(),
    )
    .unwrap();
    assert_eq!(
        stringify_json(&ycoding_schema::DomainEncode::encode(&revert)),
        text
    );
}
