mod child_output {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/child_output/mod.rs"
    ));
}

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
        self.try_redo(snapshots).await.unwrap();
    }

    async fn try_redo(
        &self,
        snapshots: &GitSnapshots,
    ) -> Result<Option<session_revert::Revert>, Error> {
        let id = session::Id::new("ses_one").unwrap();
        revert::clear(
            &self.service,
            snapshots,
            &self.service.get(&id).unwrap().unwrap(),
            60,
        )
        .await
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

const UNHELD: &str = "what is there now is not saved in a snapshot, so it was kept";

fn unheld(names: &[&str]) -> String {
    let entries = names
        .iter()
        .map(|name| format!(r#"{{"file":"{name}","reason":"{UNHELD}"}}"#))
        .collect::<Vec<_>>();
    format!("[{}]", entries.join(","))
}

fn large() -> String {
    "\0u".repeat(3 * 512 * 1024)
}

#[compio::test]
async fn a_created_file_the_user_added_to_and_then_ignored_is_kept_by_undo() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        project.write(".env", "TOKEN=1\n");
        project.write("app.txt", "new\n");
    });
    project.write(".env", "TOKEN=1\nUSER_SECRET=mine\n");
    project.write(".gitignore", ".env\n");

    let undone = history.undo(&snapshots).await;

    assert_eq!(
        project.read(".env").as_deref(),
        Some("TOKEN=1\nUSER_SECRET=mine\n")
    );
    let revert = undone.unwrap();
    assert_eq!(project.read("app.txt").as_deref(), Some("old\n"));
    assert_eq!(restored(&revert), ["app.txt"]);
    assert_eq!(not_restored(&revert), unheld(&[".env"]));
}

#[compio::test]
async fn a_large_file_written_where_the_turn_deleted_one_is_kept_by_undo() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.write("old.txt", "small\n");
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        fs::remove_file(project.path("old.txt")).unwrap();
        project.write("app.txt", "new\n");
    });
    project.write("old.txt", &large());

    let undone = history.undo(&snapshots).await;

    assert!(project.read("old.txt") == Some(large()), "old.txt was lost");
    let revert = undone.unwrap();
    assert_eq!(project.read("app.txt").as_deref(), Some("old\n"));
    assert_eq!(restored(&revert), ["app.txt"]);
    assert_eq!(not_restored(&revert), unheld(&["old.txt"]));
}

#[compio::test]
async fn a_large_file_written_after_undo_removed_one_is_kept_by_redo() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        project.write("created.txt", "new\n");
        project.write("app.txt", "new\n");
    });
    history.undo(&snapshots).await.unwrap();
    project.write("created.txt", &large());

    let redone = history.try_redo(&snapshots).await;

    assert!(
        project.read("created.txt") == Some(large()),
        "created.txt was lost"
    );
    assert_eq!(
        redone.unwrap_err().to_string(),
        "Redo would overwrite later edits, so nothing was restored. Changed since Undo: created.txt"
    );
    assert_eq!(project.read("app.txt").as_deref(), Some("old\n"));
    assert!(history.staged());
    fs::remove_file(project.path("created.txt")).unwrap();
    history.redo(&snapshots).await;
    assert_eq!(project.read("created.txt").as_deref(), Some("new\n"));
    assert_eq!(project.read("app.txt").as_deref(), Some("new\n"));
}

#[cfg(unix)]
#[compio::test]
async fn a_folder_or_link_standing_where_the_turn_had_a_file_is_left_as_it_is() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.write("dir/gone.txt", "old\n");
    project.write("old.txt", "old\n");
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        fs::remove_file(project.path("dir/gone.txt")).unwrap();
        fs::remove_file(project.path("old.txt")).unwrap();
        project.write("made.txt", "new\n");
        project.write("app.txt", "new\n");
    });
    project.write("old.txt/mine.bin", &large());
    fs::remove_file(project.path("made.txt")).unwrap();
    project.write("made.txt/mine.txt", "mine\n");
    project.write(".gitignore", "made.txt/\n");
    let elsewhere = project.root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let _ = fs::remove_dir(project.path("dir"));
    std::os::unix::fs::symlink(&elsewhere, project.path("dir")).unwrap();

    let undone = history.undo(&snapshots).await;

    assert!(
        project.read("old.txt/mine.bin") == Some(large()),
        "old.txt/mine.bin was lost"
    );
    assert_eq!(project.read("made.txt/mine.txt").as_deref(), Some("mine\n"));
    assert_eq!(
        fs::read_link(project.path("dir")).ok(),
        Some(elsewhere.clone())
    );
    assert!(!elsewhere.join("gone.txt").exists());
    let revert = undone.unwrap();
    assert_eq!(project.read("app.txt").as_deref(), Some("old\n"));
    assert_eq!(restored(&revert), ["app.txt"]);
    assert_eq!(
        not_restored(&revert),
        unheld(&["dir/gone.txt", "made.txt", "old.txt"])
    );
}

#[cfg(unix)]
#[compio::test]
async fn saved_large_files_links_and_file_folder_swaps_are_still_undone_and_redone() {
    let project = Project::new(Some("sha1"), true);
    project.write(".gitattributes", "*.crlf text eol=crlf\n");
    project.write("dos.crlf", "old\r\n");
    project.write("large.bin", &large());
    project.write("to_folder", "old\n");
    project.write("to_file/a.txt", "old\n");
    project.write("name[1].txt", "old\n");
    project.write("name1.txt", "old\n");
    std::os::unix::fs::symlink("name1.txt", project.path("link")).unwrap();
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        project.write("dos.crlf", "new\r\n");
        project.write("large.bin", "new\n");
        fs::remove_file(project.path("to_folder")).unwrap();
        project.write("to_folder/b.txt", "new\n");
        fs::remove_dir_all(project.path("to_file")).unwrap();
        project.write("to_file", "new\n");
        project.write("name[1].txt", "new\n");
        fs::remove_file(project.path("link")).unwrap();
        std::os::unix::fs::symlink("dos.crlf", project.path("link")).unwrap();
    });
    project.write("name1.txt", "mine\n");

    let revert = history.undo(&snapshots).await.unwrap();

    assert_eq!(not_restored(&revert), "[]");
    assert_eq!(project.read("name1.txt").as_deref(), Some("mine\n"));
    assert_eq!(project.read("name[1].txt").as_deref(), Some("old\n"));
    assert_eq!(project.read("dos.crlf").as_deref(), Some("old\r\n"));
    assert!(project.read("large.bin") == Some(large()));
    assert_eq!(project.read("to_folder").as_deref(), Some("old\n"));
    assert_eq!(project.read("to_file/a.txt").as_deref(), Some("old\n"));
    assert_eq!(
        fs::read_link(project.path("link")).ok(),
        Some(PathBuf::from("name1.txt"))
    );

    history.redo(&snapshots).await;

    assert_eq!(project.read("name1.txt").as_deref(), Some("mine\n"));
    assert_eq!(project.read("name[1].txt").as_deref(), Some("new\n"));
    assert_eq!(project.read("dos.crlf").as_deref(), Some("new\r\n"));
    assert_eq!(project.read("large.bin").as_deref(), Some("new\n"));
    assert_eq!(project.read("to_folder/b.txt").as_deref(), Some("new\n"));
    assert_eq!(project.read("to_file").as_deref(), Some("new\n"));
    assert_eq!(
        fs::read_link(project.path("link")).ok(),
        Some(PathBuf::from("dos.crlf"))
    );
}

#[cfg(unix)]
fn linked_folder(project: &Project) -> PathBuf {
    let target = project.root.join("elsewhere");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("inside.txt"), "mine\n").unwrap();
    fs::remove_dir_all(project.path("dir")).unwrap();
    std::os::unix::fs::symlink(&target, project.path("dir")).unwrap();
    target
}

#[cfg(unix)]
fn assert_link_untouched(project: &Project, target: &std::path::Path) {
    assert_eq!(
        fs::read_link(project.path("dir")).ok().as_deref(),
        Some(target)
    );
    assert_eq!(
        fs::read_to_string(target.join("inside.txt"))
            .ok()
            .as_deref(),
        Some("mine\n")
    );
}

#[cfg(unix)]
#[compio::test]
async fn an_edited_file_whose_folder_became_a_link_is_left_alone_while_the_rest_is_undone_and_redone()
 {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.write("dir/inside.txt", "old\n");
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        project.write("dir/inside.txt", "new\n");
        project.write("app.txt", "new\n");
    });
    let target = linked_folder(&project);

    let revert = history.undo(&snapshots).await.unwrap();

    assert_link_untouched(&project, &target);
    assert_eq!(project.read("app.txt").as_deref(), Some("old\n"));
    assert_eq!(restored(&revert), ["app.txt"]);
    assert_eq!(
        not_restored(&revert),
        r#"[{"file":"dir/inside.txt","reason":"it was changed after the turn, so it was kept"}]"#
    );

    history.redo(&snapshots).await;

    assert_link_untouched(&project, &target);
    assert_eq!(project.read("app.txt").as_deref(), Some("new\n"));
}

#[cfg(unix)]
#[compio::test]
async fn redo_names_a_file_whose_folder_became_a_link_after_undo_and_writes_nothing() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.write("dir/inside.txt", "old\n");
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        project.write("dir/inside.txt", "new\n");
        project.write("app.txt", "new\n");
    });
    history.undo(&snapshots).await.unwrap();
    let target = linked_folder(&project);

    let redone = history.try_redo(&snapshots).await;

    assert_link_untouched(&project, &target);
    assert_eq!(project.read("app.txt").as_deref(), Some("old\n"));
    assert_eq!(
        redone.unwrap_err().to_string(),
        "Redo would overwrite later edits, so nothing was restored. Changed since Undo: dir/inside.txt"
    );
}

#[cfg(unix)]
#[compio::test]
async fn undoing_a_link_the_turn_turned_into_a_folder_deletes_nothing_through_the_link() {
    let project = Project::new(Some("sha1"), true);
    let target = project.root.join("elsewhere");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("new.txt"), "mine\n").unwrap();
    std::os::unix::fs::symlink(&target, project.path("shared")).unwrap();
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        fs::remove_file(project.path("shared")).unwrap();
        project.write("shared/new.txt", "new\n");
    });

    let undone = history.undo(&snapshots).await;

    assert_eq!(
        fs::read_to_string(target.join("new.txt")).ok().as_deref(),
        Some("mine\n")
    );
    assert_eq!(not_restored(&undone.unwrap()), "[]");
    assert_eq!(
        fs::read_link(project.path("shared")).ok(),
        Some(target.clone())
    );

    history.redo(&snapshots).await;

    assert_eq!(project.read("shared/new.txt").as_deref(), Some("new\n"));
    assert!(!project.path("shared").is_symlink());
    assert_eq!(
        fs::read_to_string(target.join("new.txt")).ok().as_deref(),
        Some("mine\n")
    );
}

#[cfg(unix)]
fn replace_folder_with_link(project: &Project) -> PathBuf {
    let target = project.root.join("outside");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("small.txt"), "mine small\n").unwrap();
    fs::write(target.join("big.bin"), "mine big\n").unwrap();
    fs::remove_dir_all(project.path("dir")).unwrap();
    std::os::unix::fs::symlink(&target, project.path("dir")).unwrap();
    target
}

#[cfg(unix)]
fn assert_outside_untouched(target: &std::path::Path) {
    let mut names = fs::read_dir(target)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, ["big.bin", "small.txt"]);
    assert_eq!(
        fs::read_to_string(target.join("small.txt")).ok().as_deref(),
        Some("mine small\n")
    );
    assert_eq!(
        fs::read_to_string(target.join("big.bin")).ok().as_deref(),
        Some("mine big\n")
    );
}

#[cfg(unix)]
#[compio::test]
async fn undo_brings_back_a_folder_the_turn_replaced_with_a_link_and_redo_puts_the_link_back() {
    let project = Project::new(Some("sha1"), true);
    project.write("dir/small.txt", "old\n");
    project.write("dir/big.bin", &large());
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    let mut target = PathBuf::new();
    history.turn(&snapshots, "shell", &[], || {
        target = replace_folder_with_link(&project);
    });

    let revert = history.undo(&snapshots).await.unwrap();

    assert_outside_untouched(&target);
    assert!(!project.path("dir").is_symlink());
    assert_eq!(project.read("dir/small.txt").as_deref(), Some("old\n"));
    assert!(project.read("dir/big.bin") == Some(large()), "dir/big.bin");
    assert_eq!(not_restored(&revert), "[]");

    history.redo(&snapshots).await;

    assert_outside_untouched(&target);
    assert_eq!(fs::read_link(project.path("dir")).ok(), Some(target));
}

#[cfg(unix)]
#[compio::test]
async fn undo_names_the_large_file_it_never_saved_when_the_turn_replaced_its_folder_with_a_link() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.commit();
    let snapshots = project.snapshots();
    snapshots.capture().unwrap();
    project.write("dir/small.txt", "old\n");
    project.write("dir/big.bin", &large());
    project.commit();
    let mut history = History::new();
    let mut target = PathBuf::new();
    history.turn(&snapshots, "shell", &[], || {
        target = replace_folder_with_link(&project);
    });

    let revert = history.undo(&snapshots).await.unwrap();

    assert_outside_untouched(&target);
    assert!(!project.path("dir").is_symlink());
    assert_eq!(project.read("dir/small.txt").as_deref(), Some("old\n"));
    assert_eq!(project.read("dir/big.bin"), None);
    assert_eq!(
        not_restored(&revert),
        r#"[{"file":"dir/big.bin","reason":"it was too large to save (over 2 MiB) and is no longer there, so it cannot be brought back"}]"#
    );

    history.redo(&snapshots).await;

    assert_outside_untouched(&target);
    assert_eq!(fs::read_link(project.path("dir")).ok(), Some(target));
}

#[compio::test]
async fn undo_names_a_large_file_the_turn_deleted_that_was_never_saved() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.commit();
    project.write("big.bin", &"o".repeat(3 * 1024 * 1024));
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        fs::remove_file(project.path("big.bin")).unwrap();
    });

    let revert = history.undo(&snapshots).await.unwrap();

    assert_eq!(project.read("big.bin"), None);
    assert_eq!(
        not_restored(&revert),
        r#"[{"file":"big.bin","reason":"it was too large to save (over 2 MiB) and is no longer there, so it cannot be brought back"}]"#
    );
}

#[compio::test]
async fn undo_does_not_name_a_large_file_the_user_deleted_before_the_turn() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.commit();
    project.write("big.bin", &"o".repeat(3 * 1024 * 1024));
    let snapshots = project.snapshots();
    snapshots.capture().unwrap();
    fs::remove_file(project.path("big.bin")).unwrap();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        project.write("app.txt", "new\n");
    });

    let revert = history.undo(&snapshots).await.unwrap();

    assert_eq!(project.read("app.txt").as_deref(), Some("old\n"));
    assert_eq!(not_restored(&revert), "[]");
}

#[compio::test]
async fn undo_does_not_name_a_large_file_the_turn_itself_made_and_removed() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        project.write("made.bin", &"o".repeat(3 * 1024 * 1024));
        project.write("app.txt", "new\n");
    });
    history.turn(&snapshots, "shell", &[], || {
        fs::remove_file(project.path("made.bin")).unwrap();
    });

    let revert = history.undo(&snapshots).await.unwrap();

    assert_eq!(project.read("app.txt").as_deref(), Some("old\n"));
    assert_eq!(not_restored(&revert), "[]");
}

#[compio::test]
async fn a_snapshot_with_a_file_left_out_is_the_same_twice_and_listed_where_released_builds_look() {
    let project = Project::new(Some("sha1"), true);
    project.write("app.txt", "old\n");
    project.commit();
    project.write("big.bin", &"o".repeat(3 * 1024 * 1024));
    let snapshots = project.snapshots();

    let first = snapshots.capture().unwrap();
    let second = snapshots.capture().unwrap();

    assert_eq!(first, second);
    let list = snapshot_directory(
        &project.root.join("data"),
        "prj_one",
        &fs::canonicalize(project.root.join("project")).unwrap(),
    )
    .join("ycoding-unsaved")
    .join(first.as_lossless().to_utf8().unwrap());
    assert_eq!(fs::read_to_string(list).ok().as_deref(), Some("big.bin"));
}

#[cfg(unix)]
fn snapshot_git(project: &Project, args: &[&str]) -> (bool, String) {
    let worktree = fs::canonicalize(project.root.join("project")).unwrap();
    let directory = snapshot_directory(&project.root.join("data"), "prj_one", &worktree);
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(directory)
        .arg("--work-tree")
        .arg(&worktree)
        .args(args)
        .current_dir(worktree)
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

#[cfg(unix)]
fn staged_snapshot(revert: &session_revert::Revert) -> String {
    revert
        .snapshot
        .as_ref()
        .unwrap()
        .as_lossless()
        .to_utf8()
        .unwrap()
}

#[cfg(unix)]
#[compio::test]
async fn a_folder_the_turn_replaced_with_a_link_is_recorded_so_that_older_builds_refuse_it() {
    let project = Project::new(Some("sha1"), true);
    project.write("dir/small.txt", "old\n");
    project.write("dir/big.bin", "old\n");
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    let mut target = PathBuf::new();
    history.turn(&snapshots, "shell", &[], || {
        target = replace_folder_with_link(&project);
    });

    assert_eq!(snapshots.capture(), snapshots.capture());
    assert_eq!(
        snapshot_git(&project, &["ls-files"]).1,
        "dir/big.bin\ndir/small.txt\n"
    );
    assert!(!snapshot_git(&project, &["add", "--all", "--", "dir/small.txt"]).0);

    let revert = history.undo(&snapshots).await.unwrap();

    assert_outside_untouched(&target);
    let tree = format!("{}^{{tree}}", staged_snapshot(&revert));
    assert!(!snapshot_git(&project, &["cat-file", "-e", &tree]).0);

    history.redo(&snapshots).await;

    assert_outside_untouched(&target);
    assert_eq!(fs::read_link(project.path("dir")).ok(), Some(target));
}

#[cfg(unix)]
#[compio::test]
async fn an_ordinary_undo_keeps_a_snapshot_that_older_builds_can_read() {
    let project = Project::new(Some("sha1"), true);
    project.write("dir/small.txt", "old\n");
    project.commit();
    let snapshots = project.snapshots();
    let mut history = History::new();
    history.turn(&snapshots, "shell", &[], || {
        project.write("dir/small.txt", "new\n");
        project.write("dir/more.txt", "new\n");
    });

    let revert = history.undo(&snapshots).await.unwrap();

    let tree = format!("{}^{{tree}}", staged_snapshot(&revert));
    assert!(snapshot_git(&project, &["cat-file", "-e", &tree]).0);
    assert_eq!(snapshot_git(&project, &["ls-files"]).1, "dir/small.txt\n");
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
        let status = child_output::status(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "undo_works_whatever_git_default_object_format_differs_from_the_project",
                    "--exact",
                    "--nocapture",
                ])
                .env("GIT_CONFIG_GLOBAL", &config)
                .env(FORMAT_CHILD, default),
            None,
        )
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
