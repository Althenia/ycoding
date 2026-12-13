use std::{
    fs::{self, File, FileTimes},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use ycoding_core::{
    platform::{git::Service as Git, shell::Shell, worktree},
    resources::{config::Roots, tool_output_store},
    session::{
        cleanups::Cleanups,
        retention::Settings,
        revert::Snapshots,
        runner::Clock,
        snapshot::{GitSnapshots, snapshot_directory},
    },
};
use ycoding_schema::session;
use ycoding_store::{
    Client, KeyPart, Metadata, Options, Store,
    native::{DatabaseKind, catalog},
    project::{Directory, DirectoryTable, Project, ProjectTable},
    resources::{Shell as ShellRow, ShellTable},
    session::SessionTable,
    tuple_key,
};

#[path = "autonomy_support/mod.rs"]
mod support;

const DAY_MS: i64 = 86_400_000;
const NOW_MS: i64 = 100 * DAY_MS;
static NEXT: AtomicU64 = AtomicU64::new(0);

struct FixedClock(AtomicI64);
impl FixedClock {
    fn new(now: i64) -> Self {
        Self(AtomicI64::new(now))
    }
    fn system_time(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.0.load(Ordering::SeqCst) as u64)
    }
}
impl Clock for FixedClock {
    fn now(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
    fn sleep(&self, _milliseconds: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(std::future::pending())
    }
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(prefix: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        Self(fs::canonicalize(root).unwrap())
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Fixture {
    temp: TempDir,
    roots: Roots,
    store: Store,
    clock: Arc<FixedClock>,
    active: Arc<Mutex<Vec<session::Id>>>,
    loaded: Arc<Mutex<Vec<PathBuf>>>,
    settings: Arc<Mutex<Settings>>,
    git: Arc<Git>,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new("data-housekeeping");
        let roots = Roots::development(&temp.0).unwrap();
        fs::create_dir_all(&roots.data).unwrap();
        let store = Store::disposable(
            Options::core(),
            catalog(DatabaseKind::Core),
            Metadata::new([9; 16], 1),
        )
        .unwrap();
        Self {
            temp,
            roots,
            store,
            clock: Arc::new(FixedClock::new(NOW_MS)),
            active: Arc::default(),
            loaded: Arc::default(),
            settings: Arc::new(Mutex::new(Settings::default())),
            git: Arc::new(Git::new(16 * 1024 * 1024)),
        }
    }

    fn client(&self) -> Client {
        self.store.client()
    }

    fn cleanups(&self) -> Cleanups {
        let active = self.active.clone();
        let loaded = self.loaded.clone();
        let settings = self.settings.clone();
        Cleanups::new(
            self.client(),
            Arc::new(tool_output_store::Store::new(&self.roots)),
            self.clock.clone(),
            Arc::new(move || active.lock().unwrap().clone()),
            Arc::new(move || *settings.lock().unwrap()),
        )
        .with_data_directory(self.roots.data.clone())
        .with_git(self.git.clone())
        .with_loaded_directories(Arc::new(move || loaded.lock().unwrap().clone()))
    }

    fn cutoff(&self) -> SystemTime {
        let days = self.settings.lock().unwrap().days.max(1) as u64;
        self.clock.system_time() - Duration::from_secs(days * 86_400)
    }
}

fn set_modified(path: &Path, time: SystemTime) {
    File::open(path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(time))
        .unwrap();
}

fn age_tree(path: &Path, time: SystemTime) {
    let meta = fs::symlink_metadata(path).unwrap();
    if meta.is_symlink() {
        return;
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            age_tree(&entry.path(), time);
        }
    }
    set_modified(path, time);
}

fn insert_project(store: &Store, id: &str, worktree: &Path) {
    let id = id.to_owned();
    let worktree = worktree.to_string_lossy().into_owned();
    store
        .submit(move |tx| {
            ProjectTable::put(
                tx,
                &Project {
                    id: id.into(),
                    worktree: worktree.into(),
                    vcs: Some("git".into()),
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

fn insert_session(store: &Store, id: &str, project_id: &str, directory: &Path) {
    let mut row = support::record(id);
    row.project_id = project_id.into();
    row.directory = directory.to_string_lossy().into_owned().into();
    store
        .submit(move |tx| SessionTable::put(tx, &row))
        .unwrap()
        .wait()
        .unwrap();
}

fn delete_session(store: &Store, id: &str) {
    let key = tuple_key(&[KeyPart::String(&id.into())]);
    store
        .submit(move |tx| tx.delete::<SessionTable>(&key).map(|_| ()))
        .unwrap()
        .wait()
        .unwrap();
}

fn run_git(directory: &Path, args: &[&str]) -> String {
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
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn init_repo(directory: &Path) {
    fs::create_dir_all(directory).unwrap();
    run_git(directory, &["init", "--quiet", "-b", "main"]);
    fs::write(directory.join("README.md"), "base\n").unwrap();
    run_git(directory, &["add", "README.md"]);
    run_git(directory, &["commit", "-m", "initial"]);
}

#[compio::test]
async fn tasks_cleanup_respects_retention_boundaries_nested_activity_sessions_symlinks_and_limits()
{
    let f = Fixture::new();
    let cutoff = f.cutoff();
    let old = cutoff - Duration::from_secs(1);
    let tasks = f.roots.data.join("tasks");
    fs::create_dir_all(&tasks).unwrap();

    insert_project(&f.store, "prj_one", &f.temp.0);
    insert_session(&f.store, "ses_kept", "prj_one", &f.temp.0);

    let expired_dir = tasks.join("expired-task");
    fs::create_dir_all(expired_dir.join("nested")).unwrap();
    fs::write(expired_dir.join("nested/log.txt"), "old").unwrap();
    age_tree(&expired_dir, old);

    let expired_file = tasks.join("old-scratch.log");
    fs::write(&expired_file, "old file").unwrap();
    set_modified(&expired_file, old);

    let boundary_dir = tasks.join("boundary-task");
    fs::create_dir_all(&boundary_dir).unwrap();
    fs::write(boundary_dir.join("notes.md"), "boundary").unwrap();
    age_tree(&boundary_dir, cutoff);

    let nested_fresh = tasks.join("nested-fresh-task");
    fs::create_dir_all(nested_fresh.join("sub")).unwrap();
    fs::write(nested_fresh.join("sub/scratchpad.md"), "fresh").unwrap();
    age_tree(&nested_fresh, old);
    set_modified(&nested_fresh.join("sub/scratchpad.md"), cutoff);

    let ds_store = tasks.join(".DS_Store");
    fs::write(&ds_store, "finder").unwrap();
    set_modified(&ds_store, old);

    let decision_follow = tasks.join("decision-follow/hash");
    fs::create_dir_all(&decision_follow).unwrap();
    fs::write(decision_follow.join("state.json"), "{}").unwrap();
    age_tree(&tasks.join("decision-follow"), old);

    let session_dir = tasks.join("ses_kept");
    fs::create_dir_all(&session_dir).unwrap();
    fs::write(session_dir.join("scratchpad.md"), "session").unwrap();
    age_tree(&session_dir, old);

    let active_dir = tasks.join("ses_active_only");
    fs::create_dir_all(&active_dir).unwrap();
    fs::write(active_dir.join("scratchpad.md"), "active").unwrap();
    age_tree(&active_dir, old);
    f.active
        .lock()
        .unwrap()
        .push(session::Id::new("ses_active_only").unwrap());

    #[cfg(unix)]
    let outside = {
        let outside = f.temp.0.join("outside-target.txt");
        fs::write(&outside, "keep me").unwrap();
        set_modified(&outside, old);
        std::os::unix::fs::symlink(&outside, tasks.join("sym-task")).unwrap();
        outside
    };

    let cleanups = f.cleanups();
    assert_eq!(cleanups.tasks().await.unwrap(), 2);
    assert!(!expired_dir.exists());
    assert!(!expired_file.exists());
    assert!(boundary_dir.exists());
    assert!(nested_fresh.exists());
    assert!(ds_store.exists());
    assert!(decision_follow.join("state.json").exists());
    assert!(session_dir.exists());
    assert!(active_dir.exists());
    #[cfg(unix)]
    {
        assert!(tasks.join("sym-task").is_symlink());
        assert!(outside.exists());
    }

    delete_session(&f.store, "ses_kept");
    assert_eq!(cleanups.tasks().await.unwrap(), 1);
    assert!(!session_dir.exists());

    for index in 0..40 {
        let batch_dir = tasks.join(format!("batch-{index:02}"));
        fs::create_dir_all(&batch_dir).unwrap();
        fs::write(batch_dir.join("note.txt"), "old").unwrap();
        age_tree(&batch_dir, old);
    }
    assert_eq!(cleanups.tasks().await.unwrap(), 32);
    assert_eq!(cleanups.tasks().await.unwrap(), 8);
    assert_eq!(cleanups.tasks().await.unwrap(), 0);
    assert_eq!(f.client().active_snapshots(), 0);
}

#[compio::test]
async fn decision_follow_cleanup_respects_sessions_locks_pids_and_temp_files() {
    let f = Fixture::new();
    let cutoff = f.cutoff();
    let old = cutoff - Duration::from_secs(1);
    let server = "a".repeat(64);
    let follow_dir = f.roots.data.join("tasks/decision-follow").join(&server);
    fs::create_dir_all(&follow_dir).unwrap();

    insert_project(&f.store, "prj_one", &f.temp.0);
    insert_session(&f.store, "ses_live", "prj_one", &f.temp.0);

    let write_old = |name: &str, body: &str, time: SystemTime| {
        let path = follow_dir.join(name);
        fs::write(&path, body).unwrap();
        set_modified(&path, time);
        path
    };

    let orphan = write_old("ses_orphan.json", "{}", old);
    let live = write_old("ses_live.json", "{}", old);
    let boundary = write_old("ses_boundary.json", "{}", cutoff);
    let fresh_locked = write_old("ses_fresh_lock.json", "{}", old);
    let fresh_lock = write_old("ses_fresh_lock.json.lock", "999999\n", cutoff);
    let live_pid = write_old("ses_live_pid.json", "{}", old);
    let live_pid_lock = write_old(
        "ses_live_pid.json.lock",
        &format!("{}\n", std::process::id()),
        old,
    );

    let mut exited = Command::new("git")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let dead_pid = exited.id();
    assert!(exited.wait().unwrap().success());

    let dead_pid_file = write_old("ses_dead_pid.json", "{}", old);
    let dead_pid_lock = write_old("ses_dead_pid.json.lock", &format!("{dead_pid}\n"), old);
    let orphan_lock = write_old("ses_orphan_lock.json.lock", &format!("{dead_pid}\n"), old);
    let stale_tmp = write_old("ses_tmp.json.0123abcd.tmp", "{}", old);
    let fresh_tmp = write_old("ses_tmp_fresh.json.deadbeef.tmp", "{}", cutoff);

    let cleanups = f.cleanups();
    let removed = cleanups.decision_follow().await.unwrap();
    assert_eq!(removed, 5);
    assert!(!orphan.exists());
    assert!(!dead_pid_file.exists());
    assert!(!dead_pid_lock.exists());
    assert!(!orphan_lock.exists());
    assert!(!stale_tmp.exists());
    assert!(live.exists());
    assert!(boundary.exists());
    assert!(fresh_locked.exists());
    assert!(fresh_lock.exists());
    assert!(live_pid.exists());
    assert!(live_pid_lock.exists());
    assert!(fresh_tmp.exists());

    let empty_server = "b".repeat(64);
    let empty_dir = f
        .roots
        .data
        .join("tasks/decision-follow")
        .join(&empty_server);
    fs::create_dir_all(&empty_dir).unwrap();
    let only_file = empty_dir.join("ses_gone.json");
    fs::write(&only_file, "{}").unwrap();
    set_modified(&only_file, old);
    assert_eq!(cleanups.decision_follow().await.unwrap(), 1);
    assert!(!empty_dir.exists());
    assert_eq!(f.client().active_snapshots(), 0);
}

#[compio::test]
async fn shell_outputs_cleanup_respects_ledger_holds_symlinks_and_projects() {
    let f = Fixture::new();
    let cutoff = f.cutoff();
    let old = cutoff - Duration::from_secs(1);

    insert_project(&f.store, "prj_live", &f.temp.0);
    f.store
        .submit(|tx| {
            ShellTable::insert(
                tx,
                &ShellRow {
                    id: "sh_in_table".into(),
                    session_id: None,
                    pid: 42,
                    process_started: None,
                    owner_pid: 1,
                    owner_started: "now".into(),
                    notice_pending: 0,
                    time_created: 0,
                    time_lost: None,
                    start_seq: -1,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();

    let shell_root = f.roots.data.join("shell");
    let live_proj = shell_root.join("prj_live");
    let orphan_proj = shell_root.join("prj_orphan");
    fs::create_dir_all(&live_proj).unwrap();
    fs::create_dir_all(&orphan_proj).unwrap();

    let write_file = |dir: &Path, name: &str, time: SystemTime| {
        let path = dir.join(name);
        fs::write(&path, "output").unwrap();
        set_modified(&path, time);
        path
    };

    let expired_orphan = write_file(&orphan_proj, "sh_orphan.out", old);
    let expired_in_live = write_file(&live_proj, "sh_expired.out", old);
    let in_table = write_file(&live_proj, "sh_in_table.out", old);
    let boundary = write_file(&live_proj, "sh_boundary.out", cutoff);
    let other_name = write_file(&live_proj, "notes.out", old);
    set_modified(&orphan_proj, old);
    set_modified(&live_proj, old);

    #[cfg(unix)]
    let outside = {
        let outside = f.temp.0.join("shell-outside.out");
        fs::write(&outside, "external").unwrap();
        set_modified(&outside, old);
        std::os::unix::fs::symlink(&outside, live_proj.join("sh_sym.out")).unwrap();
        outside
    };

    let shell = Shell::new(&f.roots, f.temp.0.clone(), "prj_live", f.client())
        .await
        .unwrap();
    let config = ycoding_core::resources::config::Configuration::load(
        ycoding_core::resources::config::LoadOptions {
            directory: f.temp.0.clone(),
            roots: f.roots.clone(),
            project: false,
            content: Some("{}".into()),
            file: None,
            env: Default::default(),
        },
    )
    .unwrap();
    let mut prepared = shell
        .prepare(
            ycoding_schema::DomainDecode::decode(
                &ycoding_schema::parse_json(r#"{"command":"printf held","timeout":5000}"#).unwrap(),
            )
            .unwrap(),
            &config,
        )
        .unwrap();
    let info = shell.create(&mut prepared).await.unwrap();
    let held_path = PathBuf::from(info.file.to_utf8().unwrap());
    let exited = shell.wait(&info.id).await.unwrap();
    assert_eq!(exited.status, ycoding_schema::shell::Status::Exited);
    set_modified(&held_path, old);
    let ycoding_schema::JsonValue::String(shell_id) =
        ycoding_schema::DomainEncode::encode(&info.id)
    else {
        unreachable!();
    };
    let shell_key = tuple_key(&[KeyPart::String(&shell_id)]);
    f.store
        .submit(move |tx| tx.delete::<ShellTable>(&shell_key).map(|_| ()))
        .unwrap()
        .wait()
        .unwrap();

    let cleanups = f.cleanups();
    assert_eq!(cleanups.shell_outputs().await.unwrap(), 2);
    assert!(!expired_orphan.exists());
    assert!(!orphan_proj.exists());
    assert!(!expired_in_live.exists());
    assert!(live_proj.exists());
    assert!(in_table.exists());
    assert!(boundary.exists());
    assert!(other_name.exists());
    assert!(held_path.exists());
    #[cfg(unix)]
    {
        assert!(live_proj.join("sh_sym.out").is_symlink());
        assert!(outside.exists());
    }

    shell.shutdown().await.unwrap();
    assert_eq!(cleanups.shell_outputs().await.unwrap(), 1);
    assert!(!held_path.exists());
    assert_eq!(f.client().active_snapshots(), 0);
}

#[compio::test]
async fn snapshots_cleanup_protects_referenced_worktrees_and_loaded_directories_and_prunes_orphans()
{
    let f = Fixture::new();
    let cutoff = f.cutoff();
    let old = cutoff - Duration::from_secs(1);

    let repo_dir = f.temp.0.join("repo");
    init_repo(&repo_dir);
    let sub_dir = repo_dir.join("nested/sub");
    fs::create_dir_all(&sub_dir).unwrap();
    insert_project(&f.store, "prj_live", &repo_dir);
    insert_session(&f.store, "ses_sub", "prj_live", &sub_dir);

    let snapshots = GitSnapshots::new(
        f.git.clone(),
        f.roots.data.clone(),
        "prj_live".into(),
        repo_dir.clone(),
        sub_dir.clone(),
        true,
    );
    assert!(snapshots.capture().is_some());
    let live_snap = snapshot_directory(&f.roots.data, "prj_live", &repo_dir);
    assert!(live_snap.join("HEAD").exists());
    age_tree(&live_snap, old);

    let orphan_hash = "1".repeat(40);
    let orphan_snap = f.roots.data.join("snapshot/prj_live").join(&orphan_hash);
    fs::create_dir_all(&orphan_snap).unwrap();
    fs::write(orphan_snap.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    age_tree(&orphan_snap, old);

    let boundary_hash = "2".repeat(40);
    let boundary_snap = f.roots.data.join("snapshot/prj_live").join(&boundary_hash);
    fs::create_dir_all(&boundary_snap).unwrap();
    fs::write(boundary_snap.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    age_tree(&boundary_snap, cutoff);

    let gone_hash = "3".repeat(40);
    let gone_snap = f.roots.data.join("snapshot/prj_gone").join(&gone_hash);
    fs::create_dir_all(&gone_snap).unwrap();
    fs::write(gone_snap.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    age_tree(&gone_snap, old);

    let loaded_repo = f.temp.0.join("loaded-repo");
    init_repo(&loaded_repo);
    let loaded_snap = snapshot_directory(&f.roots.data, "prj_loaded", &loaded_repo);
    fs::create_dir_all(&loaded_snap).unwrap();
    fs::write(loaded_snap.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    age_tree(&loaded_snap, old);
    f.loaded.lock().unwrap().push(loaded_repo.clone());

    let cleanups = f.cleanups();
    assert_eq!(cleanups.snapshots().await.unwrap(), 2);
    assert!(live_snap.exists());
    assert!(boundary_snap.exists());
    assert!(!orphan_snap.exists());
    assert!(f.roots.data.join("snapshot/prj_live").exists());
    assert!(!gone_snap.exists());
    assert!(!f.roots.data.join("snapshot/prj_gone").exists());
    assert!(loaded_snap.exists());

    f.loaded.lock().unwrap().clear();
    assert_eq!(cleanups.snapshots().await.unwrap(), 1);
    assert!(!loaded_snap.exists());
    assert!(!f.roots.data.join("snapshot/prj_loaded").exists());
    assert_eq!(f.client().active_snapshots(), 0);
}

fn age_managed_worktree(git: &Git, wt_path: &Path, time: SystemTime) {
    let repo = git.discover(wt_path).unwrap().unwrap();
    age_tree(&repo.git_directory, time);
    age_tree(wt_path, time);
}

#[compio::test]
async fn worktrees_cleanup_removes_only_clean_merged_unreferenced_expired_worktrees() {
    let f = Fixture::new();
    let cutoff = f.cutoff();
    let old = cutoff - Duration::from_secs(1);

    let repo_dir = f.temp.0.join("main-repo");
    init_repo(&repo_dir);
    let repo = f.git.discover(&repo_dir).unwrap().unwrap();
    let repo_key = worktree::repository_key(&repo, "test", &repo_dir).unwrap();
    insert_project(&f.store, "prj_wt", &repo_dir);

    let wt_eligible = worktree::create_managed(&f.git, &repo, &f.roots.data, "wt-eligible")
        .unwrap()
        .worktree;
    run_git(
        &wt_eligible,
        &["commit", "--allow-empty", "-m", "merged work"],
    );
    run_git(&repo_dir, &["merge", "--ff-only", "wt-eligible"]);
    let eligible_str = wt_eligible.to_string_lossy().into_owned();
    f.store
        .submit({
            let eligible_str = eligible_str.clone();
            move |tx| {
                DirectoryTable::insert(
                    tx,
                    &Directory {
                        project_id: "prj_wt".into(),
                        directory: eligible_str.into(),
                        type_: Some("copy".into()),
                        strategy: Some("git_worktree".into()),
                        time_created: 1,
                    },
                )
            }
        })
        .unwrap()
        .wait()
        .unwrap();

    let wt_unmerged = worktree::create_managed(&f.git, &repo, &f.roots.data, "wt-unmerged")
        .unwrap()
        .worktree;
    fs::write(wt_unmerged.join("feature.txt"), "unmerged\n").unwrap();
    run_git(&wt_unmerged, &["add", "feature.txt"]);
    run_git(&wt_unmerged, &["commit", "-m", "unmerged"]);

    let wt_dirty = worktree::create_managed(&f.git, &repo, &f.roots.data, "wt-dirty")
        .unwrap()
        .worktree;
    fs::write(wt_dirty.join("untracked.txt"), "dirty\n").unwrap();

    let wt_boundary = worktree::create_managed(&f.git, &repo, &f.roots.data, "wt-boundary")
        .unwrap()
        .worktree;

    let wt_session = worktree::create_managed(&f.git, &repo, &f.roots.data, "wt-session")
        .unwrap()
        .worktree;
    let session_sub = wt_session.join("sub");
    fs::create_dir_all(&session_sub).unwrap();
    insert_session(&f.store, "ses_wt", "prj_wt", &session_sub);

    let wt_loaded = worktree::create_managed(&f.git, &repo, &f.roots.data, "wt-loaded")
        .unwrap()
        .worktree;
    f.loaded.lock().unwrap().push(wt_loaded.clone());

    let wt_locked = worktree::create_managed(&f.git, &repo, &f.roots.data, "wt-locked")
        .unwrap()
        .worktree;
    run_git(
        &repo_dir,
        &["worktree", "lock", wt_locked.to_str().unwrap()],
    );

    let wt_master = worktree::create_managed(&f.git, &repo, &f.roots.data, "master")
        .unwrap()
        .worktree;

    let dead_repo_dir = f.temp.0.join("dead-repo");
    init_repo(&dead_repo_dir);
    let dead_repo = f.git.discover(&dead_repo_dir).unwrap().unwrap();
    let wt_dangling = worktree::create_managed(&f.git, &dead_repo, &f.roots.data, "wt-dangling")
        .unwrap()
        .worktree;
    age_managed_worktree(&f.git, &wt_dangling, old);
    fs::remove_dir_all(&dead_repo_dir).unwrap();

    for wt in [
        &wt_eligible,
        &wt_unmerged,
        &wt_dirty,
        &wt_session,
        &wt_loaded,
        &wt_locked,
        &wt_master,
    ] {
        age_managed_worktree(&f.git, wt, old);
    }
    age_managed_worktree(&f.git, &wt_boundary, cutoff);

    let stray = f
        .roots
        .data
        .join("worktrees")
        .join(&repo_key)
        .join(".DS_Store");
    fs::write(&stray, "finder").unwrap();
    set_modified(&stray, old);

    let cleanups = f.cleanups();
    assert_eq!(cleanups.worktrees().await.unwrap(), 1);
    assert!(!wt_eligible.exists());
    assert!(
        !Command::new("git")
            .args(["show-ref", "--verify", "--quiet", "refs/heads/wt-eligible"])
            .current_dir(&repo_dir)
            .status()
            .unwrap()
            .success()
    );
    let copy_key = tuple_key(&[
        KeyPart::String(&"prj_wt".into()),
        KeyPart::String(&eligible_str.into()),
    ]);
    assert!(
        f.client()
            .snapshot()
            .unwrap()
            .get::<DirectoryTable>(&copy_key)
            .unwrap()
            .is_none()
    );

    for kept in [
        &wt_unmerged,
        &wt_dirty,
        &wt_boundary,
        &wt_session,
        &wt_loaded,
        &wt_locked,
        &wt_master,
        &wt_dangling,
        &stray,
    ] {
        assert!(kept.exists(), "expected {} to survive", kept.display());
    }

    delete_session(&f.store, "ses_wt");
    f.loaded.lock().unwrap().clear();
    assert_eq!(cleanups.worktrees().await.unwrap(), 2);
    assert!(!wt_session.exists());
    assert!(!wt_loaded.exists());

    fs::remove_file(&stray).unwrap();
    run_git(
        &repo_dir,
        &["worktree", "unlock", wt_locked.to_str().unwrap()],
    );
    age_managed_worktree(&f.git, &wt_locked, old);
    assert_eq!(cleanups.worktrees().await.unwrap(), 1);
    assert!(!wt_locked.exists());

    let empty_repo_dir = f.temp.0.join("empty-clean-repo");
    init_repo(&empty_repo_dir);
    let empty_repo = f.git.discover(&empty_repo_dir).unwrap().unwrap();
    let empty_key = worktree::repository_key(&empty_repo, "test", &empty_repo_dir).unwrap();
    let wt_only = worktree::create_managed(&f.git, &empty_repo, &f.roots.data, "wt-only")
        .unwrap()
        .worktree;
    age_managed_worktree(&f.git, &wt_only, old);
    assert_eq!(cleanups.worktrees().await.unwrap(), 1);
    assert!(!f.roots.data.join("worktrees").join(empty_key).exists());
    assert_eq!(f.client().active_snapshots(), 0);
}

#[compio::test]
async fn tool_outputs_and_computer_history_prune_safely_and_honor_retention_days() {
    let f = Fixture::new();
    let outputs_dir = f.roots.data.join("tool-output");
    fs::create_dir_all(&outputs_dir).unwrap();

    let three_days_old = f.clock.system_time() - Duration::from_secs(3 * 86_400 + 1);
    let tool_three_days = outputs_dir.join("tool_three_days");
    fs::write(&tool_three_days, "data").unwrap();
    set_modified(&tool_three_days, three_days_old);

    #[cfg(unix)]
    let outside = {
        let outside = f.temp.0.join("outside-tool.txt");
        fs::write(&outside, "keep").unwrap();
        set_modified(&outside, three_days_old);
        std::os::unix::fs::symlink(&outside, outputs_dir.join("tool_symlink")).unwrap();
        outside
    };

    let cleanups = f.cleanups();
    assert_eq!(cleanups.tool_outputs().await.unwrap(), 0);
    assert!(tool_three_days.exists());

    f.settings.lock().unwrap().days = 2;
    assert_eq!(cleanups.tool_outputs().await.unwrap(), 1);
    assert!(!tool_three_days.exists());
    #[cfg(unix)]
    {
        assert!(outputs_dir.join("tool_symlink").is_symlink());
        assert!(outside.exists());
    }

    let history_dir = f.roots.data.join("computer-history");
    fs::create_dir_all(&history_dir).unwrap();
    let thirty_one_days_old = f.clock.system_time() - Duration::from_secs(31 * 86_400);
    let history_cutoff = f.clock.system_time() - Duration::from_secs(30 * 86_400);
    let old_hist = history_dir.join("old.jsonl");
    let boundary_hist = history_dir.join("boundary.jsonl");
    fs::write(&old_hist, "{}\n").unwrap();
    fs::write(&boundary_hist, "{}\n").unwrap();
    set_modified(&old_hist, thirty_one_days_old);
    set_modified(&boundary_hist, history_cutoff);

    #[cfg(unix)]
    let hist_outside = {
        let outside = f.temp.0.join("outside-history.jsonl");
        fs::write(&outside, "{}\n").unwrap();
        set_modified(&outside, thirty_one_days_old);
        std::os::unix::fs::symlink(&outside, history_dir.join("sym.jsonl")).unwrap();
        outside
    };

    assert_eq!(cleanups.computer_history().await.unwrap(), 1);
    assert!(!old_hist.exists());
    assert!(boundary_hist.exists());
    #[cfg(unix)]
    {
        assert!(history_dir.join("sym.jsonl").is_symlink());
        assert!(hist_outside.exists());
    }
}

#[compio::test]
async fn full_sweep_orders_worktrees_before_snapshots_and_clears_snapshots() {
    let f = Fixture::new();
    f.settings.lock().unwrap().days = 2;
    let old = f.cutoff() - Duration::from_secs(60);

    let repo_dir = f.temp.0.join("sweep-repo");
    init_repo(&repo_dir);
    let repo = f.git.discover(&repo_dir).unwrap().unwrap();
    insert_project(&f.store, "prj_sweep", &repo_dir);

    let wt = worktree::create_managed(&f.git, &repo, &f.roots.data, "wt-sweep")
        .unwrap()
        .worktree;
    let snapshots = GitSnapshots::new(
        f.git.clone(),
        f.roots.data.clone(),
        "prj_sweep".into(),
        wt.clone(),
        wt.clone(),
        true,
    );
    assert!(snapshots.capture().is_some());
    let snap = snapshot_directory(&f.roots.data, "prj_sweep", &wt);
    assert!(snap.exists());

    age_tree(&snap, old);
    age_managed_worktree(&f.git, &wt, old);

    let sweep = f.cleanups().sweep().await;
    assert!(sweep.failures.is_empty(), "{:?}", sweep.failures);
    assert_eq!(sweep.worktrees, 1);
    assert_eq!(sweep.snapshots, 1);
    assert!(!wt.exists());
    assert!(!snap.exists());
    assert_eq!(f.client().active_snapshots(), 0);
}
