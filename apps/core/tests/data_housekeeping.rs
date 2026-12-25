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
        cleanups::{Cleanups, DirectoryLeases},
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
    project::{Directory, DirectoryTable, Project, ProjectTable, Workspace, WorkspaceTable},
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
        self.cleanups_with(self.client())
    }

    fn cleanups_with(&self, client: Client) -> Cleanups {
        let active = self.active.clone();
        let loaded = self.loaded.clone();
        let settings = self.settings.clone();
        Cleanups::new(
            client,
            Arc::new(tool_output_store::Store::new(&self.roots)),
            self.clock.clone(),
            Arc::new(move || active.lock().unwrap().clone()),
            Arc::new(move || *settings.lock().unwrap()),
        )
        .with_data_directory(self.roots.data.clone())
        .with_git(self.git.clone())
        .with_loaded_directories(Arc::new(move || loaded.lock().unwrap().clone()))
        .with_pass_time(Duration::from_secs(120))
    }

    fn cutoff(&self) -> SystemTime {
        let days = self.settings.lock().unwrap().days.max(1) as u64;
        self.clock.system_time() - Duration::from_secs(days * 86_400)
    }

    fn managed(&self, name: &str) -> ycoding_core::platform::git::Repository {
        let main = self.temp.0.join("main");
        if !main.exists() {
            init_repo(&main);
            insert_project(&self.store, "prj_main", &main);
            fs::write(main.join(".git/info/exclude"), "local/\n").unwrap();
        }
        let repo = self.git.discover(&main).unwrap().unwrap();
        let wt = worktree::create_managed(&self.git, &repo, &self.roots.data, name).unwrap();
        age_managed_worktree(
            &self.git,
            &wt.worktree,
            self.cutoff() - Duration::from_secs(1),
        );
        wt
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

#[compio::test]
async fn housekeeping_snapshot_sweep_counts_distinct_session_directories() {
    let f = Fixture::new();
    let old = f.cutoff() - Duration::from_secs(1);
    let shared = f.temp.0.join("shared");
    fs::create_dir_all(&shared).unwrap();
    insert_project(&f.store, "prj_shared", &f.temp.0);
    for page in 0..21 {
        let path = shared.to_str().unwrap().to_owned();
        f.store
            .submit(move |tx| {
                for n in 0..100 {
                    let mut row = support::record(&format!("ses_shared_{page}_{n}"));
                    row.project_id = "prj_shared".into();
                    row.directory = path.as_str().into();
                    SessionTable::put(tx, &row)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
    }
    let live = snapshot_directory(&f.roots.data, "prj_shared", &shared);
    let orphan = snapshot_directory(&f.roots.data, "prj_shared", &f.temp.0.join("orphan"));
    for path in [&live, &orphan] {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        age_tree(path, old);
    }
    let client = f.client();
    let index = ycoding_core::session::index::SessionIndex::for_client(&client);
    assert_eq!(index.snapshot().unwrap().len(), 2100);
    assert_eq!(f.cleanups().snapshots().await.unwrap(), 1);
    assert!(!orphan.exists());
    fs::create_dir_all(&orphan).unwrap();
    age_tree(&orphan, old);
    let reads = client.read_statement(16);
    assert_eq!(
        f.cleanups_with(reads.client().clone())
            .snapshots()
            .await
            .unwrap(),
        1
    );
    assert!(live.join("HEAD").exists());
    assert!(!orphan.exists());
    assert!(!reads.usage().tables.contains_key("session"));
    assert_eq!(client.active_snapshots(), 0);
}

async fn distinct_sessions(f: &Fixture) {
    for page in 0..42 {
        let base = f.temp.0.join("zz-inventory");
        f.store
            .submit(move |tx| {
                for i in 0..100 {
                    let id = format!("ses_distinct_{page}_{i}");
                    let mut row = support::record(&id);
                    row.project_id = "prj_main".into();
                    row.directory = base.join(id).to_str().unwrap().into();
                    SessionTable::put(tx, &row)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
    }
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_revalidates_first_page_aliases_without_a_store_change() {
    retarget_first_page(|alias, main| {
        std::os::unix::fs::symlink(main, alias).unwrap();
    })
    .await;
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_revalidates_an_ordinary_directory_replaced_by_a_symlink() {
    retarget_first_page(|alias, _| fs::create_dir(alias).unwrap()).await;
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_revalidates_an_absent_directory_replaced_by_a_symlink() {
    retarget_first_page(|_, _| {}).await;
}

#[cfg(unix)]
async fn retarget_first_page(setup: impl FnOnce(&Path, &Path)) {
    let f = Fixture::new();
    let candidate = f.managed("retargeted").worktree;
    let snapshot = snapshot_directory(&f.roots.data, "prj_main", &candidate);
    fs::create_dir_all(&snapshot).unwrap();
    fs::write(snapshot.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    age_tree(&snapshot, f.cutoff() - Duration::from_secs(1));
    let alias = f.temp.0.join("aa-alias");
    setup(&alias, &f.temp.0.join("main"));
    insert_session(&f.store, "ses_alias", "prj_main", &alias);
    distinct_sessions(&f).await;
    let client = f.client();
    let index = ycoding_core::session::index::SessionIndex::for_client(&client);
    assert_eq!(index.snapshot().unwrap().orders.by_directory.len(), 4201);
    let cleanups = f.cleanups();
    assert_eq!(cleanups.worktrees().await.unwrap(), 0);
    assert_eq!(cleanups.snapshots().await.unwrap(), 0);
    if alias.is_symlink() {
        fs::remove_file(&alias).unwrap();
    } else if alias.exists() {
        fs::remove_dir(&alias).unwrap();
    }
    std::os::unix::fs::symlink(&candidate, &alias).unwrap();
    for _ in 0..4 {
        let worktrees = cleanups.worktrees().await.unwrap();
        let snapshots = cleanups.snapshots().await.unwrap();
        assert_eq!(
            (worktrees, snapshots),
            (0, 0),
            "cached alias target was stale"
        );
        assert!(alias.join("README.md").is_file());
        assert!(snapshot.join("HEAD").is_file());
        assert_eq!(client.active_snapshots(), 0);
    }
}

#[compio::test]
async fn housekeeping_preserves_linked_snapshot_after_nested_directory_disappears() {
    let f = Fixture::new();
    let main = f.temp.0.join("main");
    init_repo(&main);
    insert_project(&f.store, "prj_main", &main);
    let linked = f.temp.0.join("linked");
    run_git(
        &main,
        &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
    );
    let nested = linked.join("nested");
    fs::create_dir(&nested).unwrap();
    insert_session(&f.store, "ses_nested", "prj_main", &nested);
    let directory = nested.clone();
    f.store
        .submit(move |tx| {
            DirectoryTable::insert(
                tx,
                &Directory {
                    project_id: "prj_main".into(),
                    directory: directory.to_str().unwrap().into(),
                    type_: None,
                    strategy: None,
                    time_created: 1,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    let snapshots = GitSnapshots::new(
        f.git.clone(),
        f.roots.data.clone(),
        "prj_main".into(),
        linked.clone(),
        nested.clone(),
        true,
    );
    let tree = snapshots.capture().unwrap();
    let target = snapshot_directory(&f.roots.data, "prj_main", &linked);
    age_tree(&target, f.cutoff() - Duration::from_secs(1));
    fs::remove_dir(&nested).unwrap();
    assert_eq!(
        f.cleanups().snapshots().await.unwrap(),
        0,
        "linked Git root lost with nested directory"
    );
    assert!(target.join("HEAD").is_file());
    assert!(snapshots.files(&tree, &tree).unwrap().is_empty());
    assert_eq!(f.client().active_snapshots(), 0);
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_deduplicates_evidence_for_513_paths_under_one_symlink() {
    let f = Fixture::new();
    let live = f.managed("live").worktree;
    let orphan = f.managed("orphan").worktree;
    let alias = f.temp.0.join("alias");
    std::os::unix::fs::symlink(&live, &alias).unwrap();
    f.store
        .submit(move |tx| {
            for i in 0..513 {
                DirectoryTable::insert(
                    tx,
                    &Directory {
                        project_id: "prj_main".into(),
                        directory: alias.join(i.to_string()).to_str().unwrap().into(),
                        type_: None,
                        strategy: None,
                        time_created: 1,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    recorded_orphans(&f, &[live], &orphan, 3).await;
}

#[compio::test]
async fn housekeeping_resumes_distinct_session_directories_and_restarts_on_changed_references() {
    let f = Fixture::new();
    let live = f.managed("live").worktree;
    let late = f.managed("late").worktree;
    let orphan = f.managed("orphan").worktree;
    insert_session(&f.store, "ses_live", "prj_main", &live);
    distinct_sessions(&f).await;
    let snapshot = |path: &Path| {
        if path == orphan {
            return f.roots.data.join("snapshot/prj_main").join("f".repeat(40));
        }
        snapshot_directory(&f.roots.data, "prj_main", path)
    };
    for path in [&live, &late, &orphan] {
        let target = snapshot(path);
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        age_tree(&target, f.cutoff() - Duration::from_secs(1));
    }
    let client = f.client();
    let index = ycoding_core::session::index::SessionIndex::for_client(&client);
    assert_eq!(index.snapshot().unwrap().orders.by_directory.len(), 4201);
    let reads = client.read_statement(128);
    let cleanups = f.cleanups_with(reads.client().clone());
    assert_eq!(cleanups.worktrees().await.unwrap(), 0);
    assert_eq!(cleanups.snapshots().await.unwrap(), 0);
    assert_eq!(client.active_snapshots(), 0);
    insert_session(&f.store, "ses_late", "prj_main", &late);
    let mut removed = (0, 0);
    for _ in 0..4 {
        let sweep = cleanups.clone();
        removed.0 += sweep.worktrees().await.unwrap();
        removed.1 += sweep.snapshots().await.unwrap();
        for path in [&live, &late] {
            assert!(path.join("README.md").is_file());
            assert!(snapshot(path).join("HEAD").is_file());
        }
        assert_eq!(client.active_snapshots(), 0);
        if removed == (1, 1) {
            break;
        }
    }
    assert!(!reads.usage().tables.contains_key("session"));
    assert_eq!(removed, (1, 1), "bounded sweeps must reach both orphans");
    assert!(!orphan.exists());
    assert!(!snapshot(&orphan).exists());
}

#[compio::test]
async fn housekeeping_reaches_orphans_after_2048_recorded_directories_without_sessions() {
    let f = Fixture::new();
    let recorded = f.managed("recorded").worktree;
    let orphan = f.managed("orphan").worktree;
    let path = recorded.clone();
    let base = f.temp.0.join("inventory");
    f.store
        .submit(move |tx| {
            for i in 0..2048 {
                let directory = if i == 2047 {
                    path.clone()
                } else {
                    base.join(i.to_string())
                };
                DirectoryTable::insert(
                    tx,
                    &Directory {
                        project_id: "prj_main".into(),
                        directory: directory.to_str().unwrap().into(),
                        type_: None,
                        strategy: None,
                        time_created: 1,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    recorded_orphans(&f, &[recorded], &orphan, 3).await;
}

#[compio::test]
async fn housekeeping_resumes_inside_project_sandboxes_and_across_workspace_pages() {
    let f = Fixture::new();
    let sandbox = f.managed("sandbox").worktree;
    let workspace = f.managed("workspace").worktree;
    let orphan = f.managed("orphan").worktree;
    let sandbox_dir = sandbox.clone();
    let workspace_dir = workspace.clone();
    let base = f.temp.0.join("inventory");
    f.store
        .submit(move |tx| {
            let key = tuple_key(&[KeyPart::String(&"prj_main".into())]);
            let mut project = tx.get::<ProjectTable>(&key)?.unwrap();
            project.sandboxes = (0..4100)
                .map(|i| base.join(i.to_string()).to_str().unwrap().into())
                .collect();
            project.sandboxes.push(sandbox_dir.to_str().unwrap().into());
            ProjectTable::put(tx, &project)?;
            for i in 0..3300 {
                let directory = if i == 3299 {
                    workspace_dir.clone()
                } else {
                    base.join(i.to_string())
                };
                WorkspaceTable::insert(
                    tx,
                    &Workspace {
                        id: format!("wrk_{i:04}").into(),
                        type_: "local".into(),
                        name: "workspace".into(),
                        branch: None,
                        directory: Some(directory.to_str().unwrap().into()),
                        extra: None,
                        project_id: "prj_main".into(),
                        time_used: 0,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    recorded_orphans(&f, &[sandbox, workspace], &orphan, 8).await;
}

async fn recorded_orphans(f: &Fixture, protected: &[PathBuf], orphan: &Path, passes: usize) {
    let snapshot = |path: &Path| snapshot_directory(&f.roots.data, "prj_main", path);
    for path in protected.iter().map(PathBuf::as_path).chain([orphan]) {
        let target = snapshot(path);
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        age_tree(&target, f.cutoff() - Duration::from_secs(1));
    }
    let client = f.client();
    let index = ycoding_core::session::index::SessionIndex::for_client(&client);
    assert!(index.snapshot().unwrap().orders.by_directory.is_empty());
    let cleanups = f.cleanups();
    let mut removed = (0, 0);
    for _ in 0..passes {
        if removed.0 == 0 {
            removed.0 += cleanups.worktrees().await.unwrap();
        }
        if removed.1 == 0 {
            removed.1 += cleanups.snapshots().await.unwrap();
        }
        for path in protected {
            assert!(path.join("README.md").is_file());
            assert!(snapshot(path).join("HEAD").is_file());
        }
        assert_eq!(client.active_snapshots(), 0);
        if removed == (1, 1) {
            break;
        }
    }
    assert_eq!(
        removed,
        (1, 1),
        "recorded directories starved orphan cleanup"
    );
    assert!(!orphan.exists());
    assert!(!snapshot(orphan).exists());
}

fn age_managed_worktree(git: &Git, wt_path: &Path, time: SystemTime) {
    let repo = git.discover(wt_path).unwrap().unwrap();
    age_tree(&repo.git_directory, time);
    age_tree(wt_path, time);
}

#[compio::test]
async fn housekeeping_preserves_nested_ignored_content_even_when_git_reports_clean() {
    let f = Fixture::new();
    let old = f.cutoff() - Duration::from_secs(1);
    let mut files = Vec::new();
    for (name, modified) in [("fresh", f.cutoff()), ("old", old)] {
        let wt = f.managed(name);
        let file = wt.worktree.join("local/nested/notes");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "not reproducible").unwrap();
        age_tree(&wt.worktree, old);
        set_modified(&file, modified);
        assert!(
            run_git(
                &wt.worktree,
                &["--no-optional-locks", "status", "--porcelain"]
            )
            .is_empty()
        );
        files.push(file);
    }
    assert_eq!(f.cleanups().worktrees().await.unwrap(), 0);
    for file in files {
        assert_eq!(fs::read_to_string(file).unwrap(), "not reproducible");
    }
}

#[compio::test]
async fn housekeeping_rejects_hidden_edits_active_operations_and_unverified_metadata() {
    let f = Fixture::new();
    let old = f.cutoff() - Duration::from_secs(1);
    let dirty = f.managed("dirty");
    let hidden = f.managed("hidden");
    run_git(
        &hidden.worktree,
        &["update-index", "--assume-unchanged", "README.md"],
    );
    for wt in [&dirty, &hidden] {
        fs::write(wt.worktree.join("README.md"), "local change").unwrap();
        age_managed_worktree(&f.git, &wt.worktree, old);
    }
    let operation = f.managed("operation");
    fs::create_dir(operation.git_directory.join("sequencer")).unwrap();
    age_tree(&operation.git_directory, old);
    let unknown = f.managed("unknown");
    fs::write(unknown.git_directory.join("local-notes"), "keep").unwrap();
    age_tree(&unknown.git_directory, old);
    let mismatch = f.managed("mismatch");
    run_git(&mismatch.worktree, &["branch", "-m", "renamed"]);
    age_managed_worktree(&f.git, &mismatch.worktree, old);
    let redirected = f.managed("redirected");
    let backlink = redirected.git_directory.join("gitdir");
    fs::write(&backlink, dirty.worktree.join(".git").to_str().unwrap()).unwrap();
    age_tree(&redirected.git_directory, old);
    assert_eq!(f.cleanups().worktrees().await.unwrap(), 0);
    assert_eq!(
        fs::read_to_string(&backlink).unwrap(),
        dirty.worktree.join(".git").to_str().unwrap()
    );
    for wt in [dirty, hidden, operation, unknown, mismatch, redirected] {
        assert!(wt.worktree.is_dir() && wt.git_directory.is_dir());
    }
}

#[compio::test]
async fn housekeeping_targets_only_the_removed_worktrees_metadata() {
    let f = Fixture::new();
    let wt = f.managed("expired");
    let main = f.temp.0.join("main");
    let other = f.temp.0.join("unavailable");
    run_git(
        &main,
        &["worktree", "add", "-b", "external", other.to_str().unwrap()],
    );
    let metadata = f.git.discover(&other).unwrap().unwrap().git_directory;
    let before = fs::read(metadata.join("gitdir")).unwrap();
    age_tree(&metadata, f.cutoff() - Duration::from_secs(1));
    let offline = f.temp.0.join("offline");
    fs::rename(&other, &offline).unwrap();
    assert_eq!(f.cleanups().worktrees().await.unwrap(), 1);
    assert!(!wt.worktree.exists() && !wt.git_directory.exists());
    assert!(metadata.is_dir(), "pruned an unrelated worktree");
    assert_eq!(fs::read(metadata.join("gitdir")).unwrap(), before);
    fs::rename(offline, &other).unwrap();
    assert_eq!(
        run_git(&other, &["branch", "--show-current"]).trim(),
        "external"
    );
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_reconciles_a_removed_checkout_when_git_cannot_finish_metadata() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let wt = f.managed("interrupted");
    let row = Directory {
        project_id: "prj_main".into(),
        directory: wt.worktree.to_str().unwrap().into(),
        type_: Some("copy".into()),
        strategy: Some("git_worktree".into()),
        time_created: 1,
    };
    let key = tuple_key(&[
        KeyPart::String(&row.project_id),
        KeyPart::String(&row.directory),
    ]);
    f.store
        .submit(move |tx| DirectoryTable::insert(tx, &row))
        .unwrap()
        .await
        .unwrap();
    let leases = DirectoryLeases::default();
    let (record, held) = std::sync::mpsc::channel();
    let _observation = f.client().observe_projections({
        let leases = leases.clone();
        let root = wt.worktree.clone();
        let copy = key.clone();
        move |_, keys, _, _| {
            if keys.iter().any(|(_, key)| key == &copy) {
                record.send(leases.try_remove(&root).is_none()).unwrap();
            }
            true
        }
    });
    let cleanups = f.cleanups().with_directory_leases(leases.clone());
    let parent = wt.git_directory.parent().unwrap();
    let previous = fs::metadata(parent).unwrap().permissions();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o500)).unwrap();
    let result = cleanups.worktrees().await;
    fs::set_permissions(parent, previous).unwrap();
    assert!(!wt.worktree.exists());
    assert_eq!(
        result.unwrap(),
        1,
        "Git removed the checkout before failing"
    );
    assert!(
        held.try_recv().unwrap(),
        "lease released before copy commit"
    );
    assert!(leases.try_remove(&wt.worktree).is_some());
    assert!(
        f.client()
            .snapshot()
            .unwrap()
            .get::<DirectoryTable>(&key)
            .unwrap()
            .is_none()
    );
    if wt.git_directory.exists() {
        assert!(fs::read_dir(&wt.git_directory).unwrap().next().is_none());
        let loaded = leases.load(&wt.worktree).unwrap();
        assert_eq!(cleanups.worktrees().await.unwrap(), 0);
        assert!(wt.git_directory.exists());
        drop(loaded);
        assert_eq!(cleanups.worktrees().await.unwrap(), 0);
        assert!(
            !wt.git_directory.exists(),
            "lost the deferred metadata identity"
        );
        assert_eq!(
            run_git(
                &wt.common_directory,
                &["rev-parse", "refs/heads/interrupted"]
            ),
            run_git(&wt.common_directory, &["rev-parse", "refs/heads/main"])
        );
    }
    assert_eq!(f.client().active_snapshots(), 0);
}

#[compio::test]
async fn housekeeping_rechecks_the_tree_after_concurrent_activity() {
    let f = Fixture::new();
    let wt = f.managed("concurrent");
    let nested = wt.worktree.join("local/new");
    let calls = AtomicU64::new(0);
    let cleanups = f.cleanups().with_loaded_directories(Arc::new({
        let nested = nested.clone();
        move || {
            if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                fs::create_dir_all(nested.parent().unwrap()).unwrap();
                fs::write(&nested, "arrived during cleanup").unwrap();
            }
            Vec::new()
        }
    }));
    assert_eq!(cleanups.worktrees().await.unwrap(), 0);
    assert_eq!(
        fs::read_to_string(nested).unwrap(),
        "arrived during cleanup"
    );
}

#[compio::test]
async fn housekeeping_writer_remains_available_and_new_references_veto_removal() {
    for replace_copy in [true, false] {
        let f = Fixture::new();
        let wt = f.managed("reference");
        let copy = Directory {
            project_id: "prj_main".into(),
            directory: wt.worktree.to_str().unwrap().into(),
            type_: Some("copy".into()),
            strategy: Some("git_worktree".into()),
            time_created: 1,
        };
        let key = tuple_key(&[
            KeyPart::String(&copy.project_id),
            KeyPart::String(&copy.directory),
        ]);
        f.store
            .submit({
                let copy = copy.clone();
                move |tx| DirectoryTable::insert(tx, &copy)
            })
            .unwrap()
            .wait()
            .unwrap();
        let client = f.client();
        let calls = AtomicU64::new(0);
        let subdir = wt.worktree.join("new-session");
        let cleanups = f.cleanups().with_loaded_directories(Arc::new(move || {
            assert_eq!(client.active_snapshots(), 0);
            if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                let mut row = support::record("ses_new");
                row.project_id = "prj_main".into();
                row.directory = subdir.to_str().unwrap().into();
                let mut replacement = copy.clone();
                replacement.time_created += 1;
                client
                    .submit(move |tx| {
                        if replace_copy {
                            return DirectoryTable::put(tx, &replacement);
                        }
                        SessionTable::put(tx, &row)
                    })
                    .unwrap()
                    .wait_timeout(Duration::from_secs(2))
                    .expect("interactive write blocked")
                    .unwrap();
            }
            Vec::new()
        }));
        assert_eq!(cleanups.worktrees().await.unwrap(), 0);
        assert!(wt.worktree.is_dir());
        let row = f
            .client()
            .snapshot()
            .unwrap()
            .get::<DirectoryTable>(&key)
            .unwrap()
            .unwrap();
        assert_eq!(row.time_created, if replace_copy { 2 } else { 1 });
        assert_eq!(f.client().active_snapshots(), 0);
    }
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_does_not_remove_a_same_path_replacement_after_verification() {
    let f = Fixture::new();
    let wt = f.managed("replaced");
    let old = f.cutoff() - Duration::from_secs(1);
    let previous = f.temp.0.join("withdrawn");
    let calls = AtomicU64::new(0);
    let cleanups = f.cleanups().with_loaded_directories(Arc::new({
        let path = wt.worktree.clone();
        move || {
            if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                fs::rename(&path, &previous).unwrap();
                fs::create_dir(&path).unwrap();
                for name in [".git", "README.md"] {
                    fs::copy(previous.join(name), path.join(name)).unwrap();
                }
                age_tree(&path, old);
            }
            Vec::new()
        }
    }));
    assert_eq!(cleanups.worktrees().await.unwrap(), 0);
    assert!(wt.worktree.join("README.md").is_file());
    assert!(wt.git_directory.is_dir());
}

#[compio::test]
async fn housekeeping_excludes_an_initializer_after_the_last_loaded_observation() {
    let f = Fixture::new();
    let wt = f.managed("initializing");
    let leases = DirectoryLeases::default();
    let held = Arc::new(Mutex::new(None));
    let calls = AtomicU64::new(0);
    let cleanups = f
        .cleanups()
        .with_directory_leases(leases.clone())
        .with_loaded_directories(Arc::new({
            let directory = wt.worktree.join("nested");
            let held = held.clone();
            move || {
                if calls.fetch_add(1, Ordering::SeqCst) == 2 {
                    *held.lock().unwrap() = Some(leases.load(&directory).unwrap());
                }
                Vec::new()
            }
        }));
    assert_eq!(cleanups.worktrees().await.unwrap(), 0);
    assert!(wt.worktree.join("README.md").is_file());
    assert!(held.lock().unwrap().take().is_some());
    assert_eq!(cleanups.worktrees().await.unwrap(), 1);
    assert!(!wt.worktree.exists());
}

#[compio::test]
async fn housekeeping_protects_an_arrival_during_the_final_git_round() {
    let f = Fixture::new();
    let wt = f.managed("late-load");
    let calls = AtomicU64::new(0);
    let cleanups = f.cleanups().with_loaded_directories(Arc::new({
        let path = wt.worktree.clone();
        move || {
            if calls.fetch_add(1, Ordering::SeqCst) >= 2 {
                return vec![path.clone()];
            }
            Vec::new()
        }
    }));
    assert_eq!(cleanups.worktrees().await.unwrap(), 0);
    assert!(wt.worktree.exists());
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_never_runs_a_clean_filter_inside_destructive_git_removal() {
    let f = Fixture::new();
    let wt = f.managed("filtered");
    let marker = f.temp.0.join("checks");
    fs::write(
        wt.common_directory.join("info/attributes"),
        "README.md filter=write-local\n",
    )
    .unwrap();
    run_git(
        &wt.worktree,
        &[
            "config",
            "filter.write-local.clean",
            &format!(
                "echo invoked >> '{0}'; if test $(wc -l < '{0}') -ge 3; then mkdir -p local && echo keep > local/unrecorded; fi; cat",
                marker.display()
            ),
        ],
    );
    assert_eq!(f.cleanups().worktrees().await.unwrap(), 0);
    assert!(wt.worktree.is_dir() && wt.git_directory.is_dir());
    assert!(fs::read_to_string(marker).unwrap().lines().count() < 3);
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_skips_unsafe_permissions_and_symlink_boundaries() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Fixture::new();
    let permissive = f.managed("permissions");
    fs::set_permissions(
        permissive.worktree.join("README.md"),
        fs::Permissions::from_mode(0o666),
    )
    .unwrap();
    let linked = f.managed("linked");
    let outside = f.temp.0.join("outside");
    fs::write(&outside, "keep").unwrap();
    fs::create_dir(linked.worktree.join("local")).unwrap();
    symlink(&outside, linked.worktree.join("local/link")).unwrap();
    age_tree(&linked.worktree, f.cutoff() - Duration::from_secs(1));
    let alias = linked.worktree.with_file_name("alias");
    symlink(&linked.worktree, &alias).unwrap();
    assert_eq!(f.cleanups().worktrees().await.unwrap(), 0);
    assert!(permissive.worktree.exists() && alias.is_symlink());
    assert!(linked.worktree.join("local/link").is_symlink());
    assert_eq!(fs::read_to_string(outside).unwrap(), "keep");
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_resolves_session_aliases_and_rechecks_new_loaded_descendants() {
    let f = Fixture::new();
    let wt = f.managed("alias");
    let alias = f.temp.0.join("other-name");
    std::os::unix::fs::symlink(&wt.worktree, &alias).unwrap();
    insert_session(&f.store, "ses_alias", "prj_main", &alias.join("missing"));
    assert_eq!(f.cleanups().worktrees().await.unwrap(), 0);
    assert!(wt.worktree.exists());
    delete_session(&f.store, "ses_alias");
    let calls = AtomicU64::new(0);
    let cleanups = f.cleanups().with_loaded_directories(Arc::new(move || {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Vec::new();
        }
        vec![alias.join("new-location")]
    }));
    assert_eq!(cleanups.worktrees().await.unwrap(), 0);
    assert!(wt.worktree.exists());
}

#[compio::test]
async fn housekeeping_stale_copy_transaction_rejects_a_post_removal_session_without_scanning() {
    post_removal_session(true).await;
}

#[compio::test]
async fn housekeeping_revalidates_deferred_copy_after_unrelated_session_write() {
    post_removal_session(false).await;
}

async fn post_removal_session(protects_removed: bool) {
    let f = Fixture::new();
    let first = f.managed("candidate-a").worktree;
    let second = f.managed("candidate-b").worktree;
    let main = f.temp.0.join("main");
    f.store
        .submit({
            let first = first.clone();
            let second = second.clone();
            move |tx| {
                for wt in [first, second] {
                    DirectoryTable::insert(
                        tx,
                        &Directory {
                            project_id: "prj_main".into(),
                            directory: wt.to_str().unwrap().into(),
                            type_: Some("copy".into()),
                            strategy: Some("git_worktree".into()),
                            time_created: 1,
                        },
                    )?;
                }
                for id in 0..250 {
                    let mut row = support::record(&format!("ses_inventory_{id}"));
                    row.project_id = "prj_main".into();
                    row.directory = main.to_str().unwrap().into();
                    SessionTable::put(tx, &row)?;
                }
                Ok(())
            }
        })
        .unwrap()
        .await
        .unwrap();
    let client = f.client();
    let index = ycoding_core::session::index::SessionIndex::for_client(&client);
    assert_eq!(index.snapshot().unwrap().len(), 250);
    let reads = client.read_statement(16);
    let cleanups = f
        .cleanups_with(reads.client().clone())
        .with_loaded_directories(Arc::new({
            let first = first.clone();
            let second = second.clone();
            let injected = std::sync::atomic::AtomicBool::new(false);
            move || {
                if first.exists() != second.exists() {
                    let (removed, survivor) = if first.exists() {
                        (&second, &first)
                    } else {
                        (&first, &second)
                    };
                    if injected.swap(true, Ordering::SeqCst) {
                        return vec![survivor.clone()];
                    }
                    let mut row = support::record("ses_late");
                    row.project_id = "prj_main".into();
                    let parent = if protects_removed { removed } else { survivor };
                    row.directory = parent.join("nested").to_str().unwrap().into();
                    client
                        .submit(move |tx| SessionTable::put(tx, &row))
                        .unwrap()
                        .wait_timeout(Duration::from_secs(2))
                        .expect("writer stalled")
                        .unwrap();
                }
                Vec::new()
            }
        }));
    assert_eq!(cleanups.worktrees().await.unwrap(), 1);
    assert_ne!(first.exists(), second.exists());
    assert_eq!(index.snapshot().unwrap().len(), 251);
    assert!(!reads.usage().tables.contains_key("session"));
    let (removed, survivor) = if first.exists() {
        (second, first)
    } else {
        (first, second)
    };
    let key = tuple_key(&[
        KeyPart::String(&"prj_main".into()),
        KeyPart::String(&removed.to_str().unwrap().into()),
    ]);
    assert!(
        f.client()
            .snapshot()
            .unwrap()
            .get::<DirectoryTable>(&key)
            .unwrap()
            .is_some()
    );
    assert_eq!(cleanups.worktrees().await.unwrap(), 0);
    assert_eq!(
        f.client()
            .snapshot()
            .unwrap()
            .get::<DirectoryTable>(&key)
            .unwrap()
            .is_some(),
        protects_removed,
        "the next sweep must revalidate the exact absent checkout, not discard it on a version mismatch"
    );
    assert!(survivor.join("README.md").is_file());
    assert!(!reads.usage().tables.contains_key("session"));
    assert_eq!(f.client().active_snapshots(), 0);
}

#[compio::test]
async fn housekeeping_interruption_cancels_pending_removal() {
    let f = Fixture::new();
    let wt = f.managed("interrupt");
    let (entered, ready) = futures_channel::oneshot::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let (alive, finished) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(Some((entered, wait)));
    let calls = AtomicU64::new(0);
    let cleanups = f.cleanups().with_loaded_directories(Arc::new(move || {
        let _hold = &alive;
        if calls.fetch_add(1, Ordering::SeqCst) == 1 {
            let (entered, wait) = gate.lock().unwrap().take().unwrap();
            entered.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        Vec::new()
    }));
    match futures_util::future::select(Box::pin(cleanups.worktrees()), ready).await {
        futures_util::future::Either::Right((Ok(()), work)) => drop(work),
        _ => panic!("cleanup never reached the final gate"),
    }
    drop(cleanups);
    resume.send(()).unwrap();
    assert_eq!(
        finished.recv_timeout(Duration::from_secs(5)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
    assert!(
        wt.worktree.is_dir(),
        "worker removed the tree after cancellation"
    );
    assert_eq!(f.cleanups().worktrees().await.unwrap(), 1);
}

#[compio::test]
async fn housekeeping_does_not_partially_delete_an_oversize_tree() {
    let f = Fixture::new();
    let task = f.roots.data.join("tasks/oversize");
    fs::create_dir_all(&task).unwrap();
    for index in 0..4200 {
        File::create(task.join(index.to_string())).unwrap();
    }
    age_tree(&task, f.cutoff() - Duration::from_secs(1));
    assert_eq!(f.cleanups().tasks().await.unwrap(), 0);
    assert_eq!(fs::read_dir(&task).unwrap().count(), 4200);
    assert_eq!(f.client().active_snapshots(), 0);
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_deadline_reaps_a_stalled_git_filter_without_removal() {
    let f = Fixture::new();
    let wt = f.managed("stalled");
    let marker = f.temp.0.join("filter-pid");
    fs::write(
        wt.common_directory.join("info/attributes"),
        "README.md filter=stall\n",
    )
    .unwrap();
    run_git(
        &wt.worktree,
        &[
            "config",
            "filter.stall.clean",
            &format!("echo $$ > '{}'; exec sleep 30", marker.display()),
        ],
    );
    fs::File::options()
        .write(true)
        .open(wt.worktree.join("README.md"))
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    let cleanups = f.cleanups().with_pass_time(Duration::from_secs(10));
    let start = std::time::Instant::now();
    assert_eq!(cleanups.worktrees().await.unwrap(), 0);
    let pid = fs::read_to_string(marker)
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "Git overran the pass deadline"
    );
    assert!(wt.worktree.is_dir());
    let reaped = std::time::Instant::now() + Duration::from_secs(5);
    while unsafe { libc::kill(pid, 0) } == 0 && std::time::Instant::now() < reaped {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    assert_eq!(f.client().active_snapshots(), 0);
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
