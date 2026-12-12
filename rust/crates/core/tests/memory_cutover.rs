use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime},
};
use ycoding_core::resources::memory::{
    Error, Limits, Options, Repository, Scope, Search, Service,
    cutover::{Cutover, Interrupted, Outcome, Reason, Stage, exchange, published},
    format::sha256,
    reset::Locations,
};

fn now() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1_795_000_000, 0).unwrap()
}

struct Fixture {
    path: PathBuf,
    base: PathBuf,
    data: PathBuf,
    store: Service,
    repo: String,
    children: Vec<Child>,
}

impl Fixture {
    async fn new() -> Self {
        let fixture = Self::empty();
        fixture.populate().await;
        fixture
    }

    fn empty() -> Self {
        Self::build("data", false)
    }

    fn build(data: &str, real_repository: bool) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ycoding-cutover-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let path = fs::canonicalize(path).unwrap();
        fs::create_dir(path.join("workspace")).unwrap();
        if real_repository {
            let git = |args: &[&str]| {
                assert!(
                    Command::new("git")
                        .args(args)
                        .current_dir(path.join("workspace"))
                        .output()
                        .unwrap()
                        .status
                        .success()
                );
            };
            git(&["init", "-q", "."]);
            fs::write(path.join("workspace/README.md"), "disposable\n").unwrap();
        } else {
            fs::create_dir(path.join("workspace/.git")).unwrap();
        }
        let data = path.join(data);
        let store = Service::with_clock(
            Options {
                directory: path.join("workspace"),
                home: path.clone(),
                data: data.clone(),
                repository: Some(Repository {
                    directory: path.join("workspace"),
                    common_directory: path.join("workspace/.git"),
                    worktrees: vec![path.join("workspace")],
                }),
                limits: Limits::default(),
            },
            Box::new(now),
        )
        .unwrap();
        let repo = store
            .status(Scope::Repository)
            .unwrap()
            .repository
            .unwrap()
            .id;
        let fixture = Self {
            base: data.join("memory"),
            data,
            path,
            store,
            repo,
            children: Vec::new(),
        };
        fixture.assert_disposable();
        fixture
    }

    fn assert_disposable(&self) {
        let live = std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(".local/share/ycoding"))
            .unwrap_or_default();
        for path in [&self.path, &self.data, &self.base] {
            assert!(
                path.starts_with(std::env::temp_dir().canonicalize().unwrap())
                    && !path.starts_with(&live),
                "{path:?} must be disposable and outside {live:?}"
            );
        }
        if let Some(log) = std::env::var_os("CUTOVER_PATH_LOG") {
            let mut file = fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(log)
                .unwrap();
            writeln!(
                file,
                "fixture root={} data={} base={} live_store_excluded={}",
                self.path.display(),
                self.data.display(),
                self.base.display(),
                live.display()
            )
            .unwrap();
        }
    }

    async fn populate(&self) {
        let note =
            |title: &str, body: &str| format!("---\ntype: Decision\ntitle: {title}\n---\n{body}\n");
        let repository = [
            (
                "build/rules",
                note(
                    "Build rules",
                    "Read the [ownership](../testing/ownership.md) notes first.",
                ),
            ),
            (
                "testing/ownership",
                note("Ownership", "Each crate has one owner."),
            ),
            ("notes/old", note("Old note", "Superseded wording.")),
        ];
        for (id, content) in &repository {
            self.store
                .write(Scope::Repository, id, content, None, false)
                .await
                .unwrap();
        }
        self.store
            .write(
                Scope::Knowledge,
                "testing/shared",
                &note("Shared testing", "Run only the selected targets."),
                None,
                false,
            )
            .await
            .unwrap();
        let old = self.store.read(Scope::Repository, "notes/old").unwrap();
        self.store
            .delete(Scope::Repository, "notes/old", &old.digest)
            .await
            .unwrap();
        let root = self.repository_root();
        fs::create_dir_all(root.join("notes")).unwrap();
        fs::write(
            root.join("notes/raw.md"),
            "---\ntype: Decision\nnote: cobalt\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("assets/logo.bin"), [0u8, 159, 146, 150, 255]).unwrap();
        self.store.graph(Scope::Repository).await.unwrap();
    }

    fn origin_repository(&self) -> PathBuf {
        self.base.join("repository").join(&self.repo)
    }

    fn origin_knowledge(&self) -> PathBuf {
        self.base.join("knowledge")
    }

    fn live(&self, origin: PathBuf) -> PathBuf {
        if fs::symlink_metadata(&origin).is_ok_and(|meta| meta.is_dir()) {
            return origin;
        }
        let intent: serde_json::Value =
            serde_json::from_slice(&fs::read(self.base.join(".cutover/intent")).unwrap()).unwrap();
        intent["placements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|placement| placement["origin"] == origin.to_str().unwrap())
            .map(|placement| PathBuf::from(placement["retained"].as_str().unwrap()))
            .unwrap()
    }

    fn repository_root(&self) -> PathBuf {
        self.live(self.origin_repository())
    }

    fn live_generation_file(&self, name: &str) -> PathBuf {
        published(&self.base)
            .unwrap()
            .unwrap()
            .join("repository")
            .join(&self.repo)
            .join(name)
    }

    fn knowledge_root(&self) -> PathBuf {
        self.live(self.origin_knowledge())
    }

    fn lease(&self, origin: PathBuf) -> PathBuf {
        self.live(origin.clone())
            .join(".locks")
            .join(lock_directory(&origin).file_name().unwrap())
    }

    fn reopen(&self) -> Service {
        Service::with_clock(
            Options {
                directory: self.path.join("workspace"),
                home: self.path.clone(),
                data: self.data.clone(),
                repository: Some(Repository {
                    directory: self.path.join("workspace"),
                    common_directory: self.path.join("workspace/.git"),
                    worktrees: vec![self.path.join("workspace")],
                }),
                limits: Limits::default(),
            },
            Box::new(now),
        )
        .unwrap()
    }

    fn cutover(&self) -> Cutover {
        Cutover {
            locations: Locations {
                base: self.base.clone(),
                data: self.data.clone(),
            },
            limits: Limits::default(),
            drain: Duration::ZERO,
            now: now(),
            swap: exchange,
        }
    }

    fn originals(&self) -> BTreeMap<String, String> {
        let mut found = BTreeMap::new();
        let labelled = [
            ("knowledge".to_owned(), self.knowledge_root()),
            (format!("repository/{}", self.repo), self.repository_root()),
        ];
        for (label, root) in labelled {
            let mut inside = BTreeMap::new();
            collect(&root, &root, &mut inside);
            for (path, hash) in inside {
                found.insert(format!("{label}/{path}"), hash);
            }
        }
        found
    }

    fn sleeper(&mut self) -> u32 {
        let child = Command::new("sleep").arg("120").spawn().unwrap();
        let pid = child.id();
        self.children.push(child);
        pid
    }

    fn dead_pid(&mut self) -> u32 {
        let mut child = Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
        make_writable(&self.path);
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn make_writable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_symlink() {
        return;
    }
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    if meta.is_dir()
        && let Ok(entries) = fs::read_dir(path)
    {
        for entry in entries.flatten() {
            make_writable(&entry.path());
        }
    }
}

fn collect(path: &Path, base: &Path, found: &mut BTreeMap<String, String>) {
    let meta = fs::symlink_metadata(path).unwrap();
    if meta.is_dir() {
        if path.file_name().is_some_and(|name| name == ".locks") {
            return;
        }
        for entry in fs::read_dir(path).unwrap() {
            collect(&entry.unwrap().path(), base, found);
        }
    } else {
        found.insert(
            path.strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            sha256(fs::read(path).unwrap()),
        );
    }
}

fn run(fixture: &Fixture) -> Outcome {
    fixture.cutover().run(&mut |_| Ok(())).unwrap().outcome
}

fn refusal(outcome: Outcome) -> (String, Reason) {
    match outcome {
        Outcome::Refused(refusal) => (refusal.root, refusal.reason),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn hostname() -> String {
    let mut buffer = [0u8; 256];
    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    assert_eq!(status, 0);
    let end = buffer.iter().position(|byte| *byte == 0).unwrap();
    String::from_utf8(buffer[..end].to_vec()).unwrap()
}

fn lock_directory(root: &Path) -> PathBuf {
    let name = digest(&SHA1_FOR_LEGACY_USE_ONLY, root.to_str().unwrap().as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    root.join(".locks").join(format!("{name}.lock"))
}

fn age(path: &Path, seconds: u64) {
    let file = fs::OpenOptions::new().write(true).open(path);
    let file = match file {
        Ok(file) => file,
        Err(_) => fs::File::open(path).unwrap(),
    };
    file.set_modified(SystemTime::now() - Duration::from_secs(seconds))
        .unwrap();
}

fn bun_lease(root: &Path, pid: u32, host: &str, heartbeat_age: u64) {
    let directory = lock_directory(root);
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("heartbeat"), "").unwrap();
    age(&directory.join("heartbeat"), heartbeat_age);
    fs::write(
        directory.join("meta.json"),
        format!(
            "{{\"token\":\"t\",\"pid\":{pid},\"hostname\":\"{host}\",\"createdAt\":\"2026-01-01T00:00:00.000Z\"}}"
        ),
    )
    .unwrap();
}

fn meeting_lock(root: &Path, pid: u32, lock_age: u64) {
    fs::create_dir_all(root.join(".locks")).unwrap();
    let path = root.join(".locks/meeting-write.lock");
    fs::write(&path, format!("{pid}\n")).unwrap();
    age(&path, lock_age);
}

fn native_writer_blocked(root: &Path) -> bool {
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".locks/collection.lock"))
        .unwrap();
    file.try_lock().is_err()
}

fn bun_lease_fresh(lease: &Path) -> bool {
    fs::metadata(lease.join("heartbeat"))
        .and_then(|meta| meta.modified())
        .is_ok_and(|modified| modified.elapsed().unwrap_or_default() < Duration::from_secs(60))
}

fn meeting_writer_blocked(root: &Path) -> bool {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(".locks/meeting-write.lock"))
        .is_err()
}

fn assert_old_roots_authoritative(fixture: &Fixture, before: &BTreeMap<String, String>) {
    assert!(fixture.origin_knowledge().is_dir() && fixture.origin_repository().is_dir());
    assert_eq!(&fixture.originals(), before);
    assert!(!fixture.base.join(".cutover/intent").exists());
    assert!(
        fs::read_dir(fixture.base.join(".cutover"))
            .unwrap()
            .flatten()
            .all(|entry| !entry.file_name().to_string_lossy().starts_with("retained-"))
    );
    assert_eq!(published(&fixture.base).unwrap(), None);
    assert!(!fixture.base.join(".cutover/pointer").exists());
    let leftovers = fs::read_dir(fixture.base.join(".cutover"))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("gen-"))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(leftovers, 0);
    assert_eq!(
        fixture
            .store
            .read(Scope::Repository, "build/rules")
            .unwrap()
            .id,
        "build/rules"
    );
}

#[tokio::test]
async fn a_native_writer_holding_its_root_blocks_publication() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let held = fs::OpenOptions::new()
        .write(true)
        .open(fixture.repository_root().join(".locks/collection.lock"))
        .unwrap();
    held.try_lock().unwrap();
    let (root, reason) = refusal(run(&fixture));
    assert_eq!(reason, Reason::NativeWriterActive);
    assert_eq!(root, format!("repository/{}", fixture.repo));
    assert_old_roots_authoritative(&fixture, &before);
    drop(held);
    assert!(matches!(run(&fixture), Outcome::Published { .. }));
}

#[tokio::test]
async fn a_bun_lease_with_a_fresh_heartbeat_blocks_publication() {
    let mut fixture = Fixture::new().await;
    let before = fixture.originals();
    let pid = fixture.sleeper();
    bun_lease(&fixture.knowledge_root(), pid, &hostname(), 0);
    let (root, reason) = refusal(run(&fixture));
    assert_eq!(reason, Reason::BunLeaseHeld);
    assert_eq!(root, "knowledge");
    assert_old_roots_authoritative(&fixture, &before);
    assert!(
        lock_directory(&fixture.knowledge_root())
            .join("meta.json")
            .exists()
    );
}

#[tokio::test]
async fn a_paused_bun_writer_whose_lease_expired_still_blocks_publication() {
    let mut fixture = Fixture::new().await;
    let before = fixture.originals();
    let pid = fixture.sleeper();
    bun_lease(&fixture.repository_root(), pid, &hostname(), 3600);
    let (root, reason) = refusal(run(&fixture));
    assert_eq!(reason, Reason::BunLeaseOwnerAlive);
    assert_eq!(root, format!("repository/{}", fixture.repo));
    assert_old_roots_authoritative(&fixture, &before);
    assert!(
        lock_directory(&fixture.repository_root())
            .join("meta.json")
            .exists()
    );
}

#[tokio::test]
async fn a_bun_lease_owned_by_another_host_cannot_be_verified_and_blocks_publication() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    bun_lease(&fixture.knowledge_root(), 1, "another-host.invalid", 3600);
    let (_, reason) = refusal(run(&fixture));
    assert_eq!(reason, Reason::BunLeaseUnverifiable);
    assert_old_roots_authoritative(&fixture, &before);
}

#[tokio::test]
async fn an_expired_bun_lease_with_a_dead_owner_is_broken_and_cutover_proceeds() {
    let mut fixture = Fixture::new().await;
    let pid = fixture.dead_pid();
    bun_lease(&fixture.origin_knowledge(), pid, &hostname(), 3600);
    assert!(matches!(run(&fixture), Outcome::Published { .. }));
    assert!(!fixture.lease(fixture.origin_knowledge()).exists());
}

#[tokio::test]
async fn a_meeting_writer_lock_held_by_a_live_process_blocks_publication() {
    let mut fixture = Fixture::new().await;
    let before = fixture.originals();
    let pid = fixture.sleeper();
    meeting_lock(&fixture.knowledge_root(), pid, 3600);
    let (root, reason) = refusal(run(&fixture));
    assert_eq!(reason, Reason::MeetingWriterActive);
    assert_eq!(root, "knowledge");
    assert_old_roots_authoritative(&fixture, &before);
    assert!(
        fixture
            .knowledge_root()
            .join(".locks/meeting-write.lock")
            .exists()
    );
}

#[tokio::test]
async fn a_meeting_lock_with_a_dead_owner_is_reclaimed_and_cutover_proceeds() {
    let mut fixture = Fixture::new().await;
    let pid = fixture.dead_pid();
    meeting_lock(&fixture.knowledge_root(), pid, 3600);
    assert!(matches!(run(&fixture), Outcome::Published { .. }));
    assert!(
        !fixture
            .knowledge_root()
            .join(".locks/meeting-write.lock")
            .exists()
    );
}

#[tokio::test]
async fn a_second_cutover_while_one_runs_is_refused() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let mut nested = None;
    let outcome = fixture
        .cutover()
        .run(&mut |stage| {
            if stage != Stage::Backup {
                return Ok(());
            }
            nested = Some(fixture.cutover().run(&mut |_| Ok(())).unwrap().outcome);
            Err(Interrupted)
        })
        .unwrap_err();
    assert_eq!(outcome, Error::Unavailable);
    assert_eq!(refusal(nested.unwrap()).1, Reason::CutoverRunning);
    assert_eq!(fixture.originals(), before);
}

fn legacy_writers_rejected_at(origin: &Path) -> (bool, bool, bool) {
    let native = fs::create_dir_all(origin.join(".locks")).is_err()
        && fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(origin.join(".locks/collection.lock"))
            .is_err();
    (
        native,
        fs::create_dir_all(lock_directory(origin)).is_err(),
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(origin.join(".locks/meeting-write.lock"))
            .is_err(),
    )
}

#[tokio::test]
async fn drained_writers_publish_one_generation_and_every_legacy_writer_is_refused() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let origins = [fixture.origin_knowledge(), fixture.origin_repository()];
    let mut during = Vec::new();
    let outcome = fixture
        .cutover()
        .run(&mut |stage| {
            if stage == Stage::Staging {
                for origin in &origins {
                    during.push((
                        legacy_writers_rejected_at(origin),
                        origin.is_dir(),
                        native_writer_blocked(&fixture.live(origin.clone())),
                        bun_lease_fresh(&fixture.lease(origin.clone())),
                        meeting_writer_blocked(&fixture.live(origin.clone())),
                    ));
                }
            }
            Ok(())
        })
        .unwrap()
        .outcome;
    assert_eq!(
        during,
        vec![((true, true, true), false, true, true, true); 2]
    );
    let Outcome::Published { generation, digest } = outcome else {
        panic!("expected publication");
    };
    assert_eq!(fixture.originals(), before);
    for origin in &origins {
        assert!(origin.is_file());
        assert_eq!(legacy_writers_rejected_at(origin), (true, true, true));
        let live = fixture.live(origin.clone());
        assert!(!lock_directory(origin).exists());
        assert!(
            !live
                .join(".locks")
                .join(lock_directory(origin).file_name().unwrap())
                .exists()
        );
        assert!(!live.join(".locks/meeting-write.lock").exists());
    }
    let directory = published(&fixture.base).unwrap().unwrap();
    assert!(directory.ends_with(format!(".cutover/gen-{generation}")));
    assert_eq!(digest.len(), 64);
    let listing = fixture.store.list(Scope::Repository, None, None).unwrap();
    assert_eq!(listing.total, 2);
    assert_eq!(
        fixture.store.status(Scope::Repository).unwrap().root,
        directory.join("repository").join(&fixture.repo)
    );
    assert_eq!(
        fixture
            .store
            .status(Scope::Knowledge)
            .unwrap()
            .knowledge_root,
        directory.join("knowledge")
    );
    assert_eq!(run(&fixture), Outcome::Verified { generation, digest });
}

#[tokio::test]
async fn after_publication_every_read_and_write_uses_only_the_generation() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    assert!(matches!(run(&fixture), Outcome::Published { .. }));
    let migrated = fixture
        .store
        .read(Scope::Repository, "build/rules")
        .unwrap();
    let legacy = fs::read_to_string(fixture.repository_root().join("build/rules.md")).unwrap();
    assert_eq!(migrated.content, legacy);
    let created = fixture
        .store
        .write(
            Scope::Repository,
            "build/new",
            "---\ntype: Decision\ntitle: New\n---\nAfter cutover.\n",
            None,
            false,
        )
        .await
        .unwrap();
    assert!(created.created);
    assert!(!fixture.repository_root().join("build/new.md").exists());
    assert_eq!(fixture.originals(), before);
    fs::write(
        fixture.repository_root().join("build/legacy-only.md"),
        "---\ntype: Decision\n---\nWritten to the retired root.\n",
    )
    .unwrap();
    assert!(matches!(
        fixture.store.read(Scope::Repository, "build/legacy-only"),
        Err(Error::NotFound)
    ));
    let search = fixture
        .store
        .search(
            Scope::Repository,
            ycoding_core::resources::memory::Search {
                query: "retired",
                limit: None,
                type_: None,
                tag: None,
            },
        )
        .unwrap();
    assert!(search.hits.is_empty());
}

#[tokio::test]
async fn a_damaged_generation_is_an_error_and_never_falls_back_to_the_old_roots() {
    let fixture = Fixture::new().await;
    assert!(matches!(run(&fixture), Outcome::Published { .. }));
    let directory = published(&fixture.base).unwrap().unwrap();
    make_writable(&directory);
    fs::remove_dir_all(&directory).unwrap();
    assert!(published(&fixture.base).is_err());
    assert!(
        fixture
            .store
            .read(Scope::Repository, "build/rules")
            .is_err()
    );
    assert!(fixture.cutover().run(&mut |_| Ok(())).is_err());
}

async fn interrupted_then_restarted(stage: Stage) {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let crashed = fixture.cutover().run(&mut |at| {
        if at == stage {
            Err(Interrupted)
        } else {
            Ok(())
        }
    });
    assert!(crashed.is_err());
    let published_before = published(&fixture.base).unwrap().is_some();
    assert_eq!(published_before, stage == Stage::AfterPublish);
    assert_eq!(fixture.originals(), before);
    let outcome = run(&fixture);
    match (stage, &outcome) {
        (Stage::AfterPublish, Outcome::Verified { .. }) => {}
        (_, Outcome::Published { .. }) => {}
        other => panic!("unexpected outcome after {stage:?}: {other:?}"),
    }
    let directory = published(&fixture.base).unwrap().unwrap();
    let names = fs::read_dir(fixture.base.join(".cutover"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        names.iter().filter(|name| name.starts_with("gen-")).count(),
        1
    );
    assert!(names.iter().all(|name| !name.starts_with("staging-")));
    let backups = fs::read_dir(fixture.data.join("memory-rollback"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(backups.len(), 1);
    assert!(backups.iter().all(|name| !name.ends_with(".partial")));
    let mut copied = BTreeMap::new();
    collect(&directory.join("knowledge"), &directory, &mut copied);
    collect(&directory.join("repository"), &directory, &mut copied);
    let expected = before
        .iter()
        .map(|(path, hash)| (path.clone(), hash.clone()))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(copied, expected);
    assert_eq!(fixture.originals(), before);
    let migrated = fixture
        .store
        .read(Scope::Repository, "build/rules")
        .unwrap();
    let again = fixture
        .store
        .write(
            Scope::Repository,
            "build/rules",
            &migrated.content.replace("Read the", "Study the"),
            Some(&migrated.digest),
            false,
        )
        .await
        .unwrap();
    assert!(!again.created);
    let trash = fixture.store.trash(Scope::Repository, None, None).unwrap();
    assert_eq!(trash.entries.len(), 1);
    assert_eq!(trash.entries[0].id, "notes/old");
    let raw = fs::read(
        directory
            .join("repository")
            .join(&fixture.repo)
            .join("notes/raw.md"),
    )
    .unwrap();
    assert_eq!(raw, b"---\ntype: Decision\nnote: cobalt\n");
    assert_eq!(
        fs::read(
            directory
                .join("repository")
                .join(&fixture.repo)
                .join("assets/logo.bin")
        )
        .unwrap(),
        [0u8, 159, 146, 150, 255]
    );
}

#[tokio::test]
async fn an_interrupt_during_backup_leaves_one_complete_generation_after_restart() {
    interrupted_then_restarted(Stage::Backup).await;
}

#[tokio::test]
async fn an_interrupt_during_staging_leaves_one_complete_generation_after_restart() {
    interrupted_then_restarted(Stage::Staging).await;
}

#[tokio::test]
async fn an_interrupt_before_the_pointer_is_published_leaves_one_complete_generation_after_restart()
{
    interrupted_then_restarted(Stage::BeforePublish).await;
}

#[tokio::test]
async fn an_interrupt_right_after_the_pointer_is_published_verifies_without_importing_again() {
    interrupted_then_restarted(Stage::AfterPublish).await;
}

#[tokio::test]
async fn a_failed_backup_comparison_leaves_the_old_stores_authoritative_and_untouched() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let outcome = fixture
        .cutover()
        .run(&mut |stage| {
            if stage == Stage::Backup {
                let partial = fs::read_dir(fixture.data.join("memory-rollback"))
                    .unwrap()
                    .flatten()
                    .find(|entry| entry.file_name().to_string_lossy().ends_with(".partial"))
                    .unwrap()
                    .path();
                let mut file = fs::OpenOptions::new()
                    .append(true)
                    .open(partial.join("knowledge/testing/shared.md"))
                    .unwrap();
                file.write_all(b"tampered").unwrap();
            }
            Ok(())
        })
        .unwrap()
        .outcome;
    let (root, reason) = refusal(outcome);
    assert_eq!(root, "knowledge");
    assert!(matches!(reason, Reason::BackupMismatch(identity) if identity == "testing/shared.md"));
    assert_old_roots_authoritative(&fixture, &before);
    assert!(
        fs::read_dir(fixture.data.join("memory-rollback"))
            .map(|entries| entries.flatten().count())
            .unwrap_or(0)
            == 0
    );
}

#[tokio::test]
async fn the_backup_is_read_only_and_outside_the_active_store() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new().await;
    assert!(matches!(run(&fixture), Outcome::Published { .. }));
    let backups = fs::read_dir(fixture.data.join("memory-rollback"))
        .unwrap()
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(backups.len(), 1);
    let backup = backups[0].path();
    assert!(!backup.starts_with(&fixture.base));
    let file = backup.join("knowledge/testing/shared.md");
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o222, 0);
    assert!(fs::OpenOptions::new().write(true).open(&file).is_err());
    assert_eq!(
        fs::read(&file).unwrap(),
        fs::read(fixture.knowledge_root().join("testing/shared.md")).unwrap()
    );
}

#[tokio::test]
async fn a_store_that_does_not_exist_has_nothing_to_migrate_and_creates_nothing() {
    let fixture = Fixture::empty();
    assert_eq!(run(&fixture), Outcome::NothingToMigrate);
    assert!(!fixture.data.exists());
    assert_eq!(published(&fixture.base).unwrap(), None);
}

#[tokio::test]
async fn the_service_entry_point_migrates_a_disposable_store_and_a_reopened_service_reads_only_the_generation()
 {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let run = fixture.store.cut_over().unwrap();
    let Outcome::Published { generation, .. } = run.outcome else {
        panic!("expected publication, got {:?}", run.outcome);
    };
    assert!(run.recovered.is_empty() && run.foreign.is_empty());
    assert!(fixture.origin_knowledge().is_file() && fixture.origin_repository().is_file());
    assert_eq!(fixture.originals(), before);
    let reopened = fixture.reopen();
    assert_eq!(
        reopened.read(Scope::Repository, "build/rules").unwrap().id,
        "build/rules"
    );
    assert!(
        reopened
            .status(Scope::Repository)
            .unwrap()
            .root
            .ends_with(format!(
                ".cutover/gen-{generation}/repository/{}",
                fixture.repo
            ))
    );
    let created = reopened
        .write(
            Scope::Repository,
            "build/after",
            "---\ntype: Decision\ntitle: After\n---\nWritten after the cutover.\n",
            None,
            false,
        )
        .await
        .unwrap();
    assert!(created.created);
    assert_eq!(fixture.originals(), before);
    assert_eq!(
        reopened.list(Scope::Repository, None, None).unwrap().total,
        3
    );
    assert!(matches!(
        reopened.cut_over().unwrap().outcome,
        Outcome::Verified { .. }
    ));
}

thread_local! {
    static SWAPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn without_atomic_swap(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from_raw_os_error(libc::ENOTSUP))
}

fn across_filesystems(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from_raw_os_error(libc::EXDEV))
}

fn second_swap_across_filesystems(first: &Path, second: &Path) -> std::io::Result<()> {
    let call = SWAPS.with(|calls| {
        calls.set(calls.get() + 1);
        calls.get()
    });
    if call == 2 {
        return across_filesystems(first, second);
    }
    exchange(first, second)
}

#[tokio::test]
async fn a_filesystem_without_an_atomic_swap_cannot_prove_exclusion_and_keeps_the_old_roots() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let mut cutover = fixture.cutover();
    cutover.swap = without_atomic_swap;
    let (root, reason) = refusal(cutover.run(&mut |_| Ok(())).unwrap().outcome);
    assert_eq!(root, "knowledge");
    assert_eq!(reason, Reason::LegacyWriterMayReopen);
    assert_old_roots_authoritative(&fixture, &before);
}

#[tokio::test]
async fn a_root_whose_retained_location_is_on_another_filesystem_is_refused_untouched() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let mut cutover = fixture.cutover();
    cutover.swap = across_filesystems;
    let (root, reason) = refusal(cutover.run(&mut |_| Ok(())).unwrap().outcome);
    assert_eq!(root, "knowledge");
    assert!(matches!(reason, Reason::FenceUnavailable(_)));
    assert_old_roots_authoritative(&fixture, &before);
}

#[tokio::test]
async fn a_swap_that_fails_after_the_first_root_was_fenced_gives_that_root_back() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    SWAPS.with(|calls| calls.set(0));
    let mut cutover = fixture.cutover();
    cutover.swap = second_swap_across_filesystems;
    let (root, reason) = refusal(cutover.run(&mut |_| Ok(())).unwrap().outcome);
    assert_eq!(root, format!("repository/{}", fixture.repo));
    assert!(matches!(reason, Reason::FenceUnavailable(_)));
    assert_old_roots_authoritative(&fixture, &before);
}

fn crash_at(fixture: &Fixture, stage: Stage, occurrence: usize) {
    let mut seen = 0;
    let crashed = fixture.cutover().run(&mut |at| {
        if at == stage {
            seen += 1;
            if seen == occurrence {
                return Err(Interrupted);
            }
        }
        Ok(())
    });
    assert!(crashed.is_err());
}

fn intent_nonce(fixture: &Fixture) -> String {
    let intent: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture.base.join(".cutover/intent")).unwrap()).unwrap();
    intent["nonce"].as_str().unwrap().to_owned()
}

fn retained_entries(fixture: &Fixture) -> Vec<String> {
    let mut names = fs::read_dir(fixture.base.join(".cutover"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("retained-"))
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[tokio::test]
async fn an_interrupt_with_the_intent_durable_and_nothing_swapped_rolls_back_and_migrates_on_restart()
 {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    crash_at(&fixture, Stage::Intent, 1);
    assert!(fixture.origin_knowledge().is_dir() && fixture.origin_repository().is_dir());
    assert_eq!(fixture.originals(), before);
    assert_eq!(retained_entries(&fixture).len(), 2);
    let first = intent_nonce(&fixture);
    let mut stages = Vec::new();
    let outcome = fixture
        .cutover()
        .run(&mut |at| {
            stages.push(at);
            Ok(())
        })
        .unwrap()
        .outcome;
    assert!(matches!(outcome, Outcome::Published { .. }));
    assert!(stages.contains(&Stage::Intent));
    assert_ne!(intent_nonce(&fixture), first);
    assert!(
        retained_entries(&fixture)
            .iter()
            .all(|name| !name.contains(&first))
    );
    assert_eq!(fixture.originals(), before);
}

#[tokio::test]
async fn an_interrupt_right_after_the_first_swap_restores_every_root_byte_identically_before_fencing_again()
 {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    crash_at(&fixture, Stage::Swapped, 1);
    assert!(fixture.origin_knowledge().is_file());
    assert!(fixture.origin_repository().is_dir());
    assert_eq!(fixture.originals(), before);
    let first = intent_nonce(&fixture);
    let mut restored = Vec::new();
    let outcome = fixture
        .cutover()
        .run(&mut |at| {
            if at == Stage::Intent {
                restored.push((
                    fixture.origin_knowledge().is_dir() && fixture.origin_repository().is_dir(),
                    fixture.originals() == before,
                    intent_nonce(&fixture) != first,
                ));
            }
            Ok(())
        })
        .unwrap()
        .outcome;
    assert!(matches!(outcome, Outcome::Published { .. }));
    assert_eq!(restored, vec![(true, true, true)]);
    assert_eq!(fixture.originals(), before);
}

#[tokio::test]
async fn an_interrupt_after_every_root_is_swapped_resumes_the_same_fence_without_fencing_again() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    crash_at(&fixture, Stage::Swapped, 2);
    assert!(fixture.origin_knowledge().is_file() && fixture.origin_repository().is_file());
    assert_eq!(fixture.originals(), before);
    let first = intent_nonce(&fixture);
    let retained = retained_entries(&fixture);
    let mut stages = Vec::new();
    let outcome = fixture
        .cutover()
        .run(&mut |at| {
            stages.push(at);
            Ok(())
        })
        .unwrap()
        .outcome;
    assert!(matches!(outcome, Outcome::Published { .. }));
    assert!(!stages.contains(&Stage::Intent) && !stages.contains(&Stage::Swapped));
    assert_eq!(intent_nonce(&fixture), first);
    assert_eq!(retained_entries(&fixture), retained);
    assert_eq!(fixture.originals(), before);
}

#[tokio::test]
async fn a_directory_recreated_at_the_old_path_is_refused_and_nothing_is_overwritten_or_merged() {
    let fixture = Fixture::new().await;
    crash_at(&fixture, Stage::Swapped, 2);
    let origin = fixture.origin_knowledge();
    fs::remove_file(&origin).unwrap();
    fs::create_dir(&origin).unwrap();
    fs::write(origin.join("intruder.md"), "written by a previous writer").unwrap();
    let retained = fixture.live(fixture.origin_repository());
    let intruder = tree(&origin);
    let kept = tree(&retained);
    let (root, reason) = refusal(run(&fixture));
    assert_eq!(root, "knowledge");
    assert_eq!(reason, Reason::ForeignEntry("knowledge".into()));
    assert_eq!(tree(&origin), intruder);
    assert_eq!(tree(&retained), kept);
    assert_eq!(published(&fixture.base).unwrap(), None);
    assert!(fixture.base.join(".cutover/intent").exists());
}

#[tokio::test]
async fn a_replaced_stand_in_is_recognised_by_identity_and_refused() {
    let fixture = Fixture::new().await;
    crash_at(&fixture, Stage::Swapped, 2);
    let origin = fixture.origin_repository();
    let text = fs::read(&origin).unwrap();
    fs::remove_file(&origin).unwrap();
    fs::write(&origin, text).unwrap();
    let (root, reason) = refusal(run(&fixture));
    assert_eq!(root, format!("repository/{}", fixture.repo));
    assert_eq!(
        reason,
        Reason::ForeignEntry(format!("repository/{}", fixture.repo))
    );
    assert_eq!(published(&fixture.base).unwrap(), None);
    assert!(fixture.base.join(".cutover/intent").exists());
}

#[tokio::test]
async fn a_retained_root_that_changed_after_the_fence_is_restored_with_its_data_and_not_published()
{
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    crash_at(&fixture, Stage::Staging, 1);
    let file = fixture.knowledge_root().join("testing/shared.md");
    fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(b"late write")
        .unwrap();
    let (root, reason) = refusal(run(&fixture));
    assert_eq!((root.as_str(), reason), ("base", Reason::SourceChanged));
    assert!(fixture.origin_knowledge().is_dir() && fixture.origin_repository().is_dir());
    let after = fixture.originals();
    let changed = after
        .iter()
        .filter(|(path, hash)| before.get(*path) != Some(*hash))
        .map(|(path, _)| path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(changed, vec!["knowledge/testing/shared.md"]);
    assert_eq!(published(&fixture.base).unwrap(), None);
    assert!(!fixture.base.join(".cutover/intent").exists());
    assert!(retained_entries(&fixture).is_empty());
}

#[tokio::test]
async fn a_writer_that_slips_in_before_the_swap_is_caught_and_its_write_is_kept_in_the_restored_root()
 {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let origin = fixture.origin_knowledge();
    let outcome = fixture
        .cutover()
        .run(&mut |at| {
            if at == Stage::Intent {
                fs::write(
                    origin.join("slipped.md"),
                    "---\ntype: Decision\n---\nLate.\n",
                )
                .unwrap();
            }
            Ok(())
        })
        .unwrap()
        .outcome;
    let (root, reason) = refusal(outcome);
    assert_eq!((root.as_str(), reason), ("base", Reason::SourceChanged));
    assert!(fixture.origin_knowledge().is_dir() && fixture.origin_repository().is_dir());
    assert!(origin.join("slipped.md").exists());
    assert_eq!(published(&fixture.base).unwrap(), None);
    assert!(!fixture.base.join(".cutover/intent").exists());
    assert!(retained_entries(&fixture).is_empty());
    let mut expected = before;
    expected.insert(
        "knowledge/slipped.md".into(),
        sha256("---\ntype: Decision\n---\nLate.\n"),
    );
    assert_eq!(fixture.originals(), expected);
}

#[tokio::test]
async fn a_writer_holding_an_open_handle_across_the_swap_is_caught_by_the_digest_check() {
    let fixture = Fixture::new().await;
    let mut handle = fs::OpenOptions::new()
        .append(true)
        .open(fixture.origin_knowledge().join("testing/shared.md"))
        .unwrap();
    let outcome = fixture
        .cutover()
        .run(&mut |at| {
            if at == Stage::Staging {
                handle
                    .write_all(b"written through a handle opened before the swap")
                    .unwrap();
            }
            Ok(())
        })
        .unwrap()
        .outcome;
    let (root, reason) = refusal(outcome);
    assert_eq!((root.as_str(), reason), ("base", Reason::SourceChanged));
    assert!(fixture.origin_knowledge().is_dir() && fixture.origin_repository().is_dir());
    let text = fs::read_to_string(fixture.origin_knowledge().join("testing/shared.md")).unwrap();
    assert!(text.ends_with("written through a handle opened before the swap"));
    assert_eq!(published(&fixture.base).unwrap(), None);
    assert!(!fixture.base.join(".cutover/intent").exists());
}

async fn crashed_with_sealed_backup(fixture: &Fixture) -> PathBuf {
    let crashed = fixture.cutover().run(&mut |at| {
        if at == Stage::Staging {
            Err(Interrupted)
        } else {
            Ok(())
        }
    });
    assert!(crashed.is_err());
    let backups = fs::read_dir(fixture.data.join("memory-rollback"))
        .unwrap()
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(backups.len(), 1);
    backups[0].path()
}

fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode()
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[tokio::test]
async fn a_sealed_backup_with_the_sealed_mode_and_unchanged_bytes_is_accepted_on_restart() {
    let fixture = Fixture::new().await;
    let backup = crashed_with_sealed_backup(&fixture).await;
    let file = backup.join("knowledge/index.md");
    assert_eq!(mode_of(&file) & 0o222, 0);
    assert!(matches!(run(&fixture), Outcome::Published { .. }));
}

#[tokio::test]
async fn a_sealed_backup_with_the_sealed_mode_but_one_changed_byte_is_a_mismatch() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let backup = crashed_with_sealed_backup(&fixture).await;
    let file = backup.join("knowledge/index.md");
    let sealed = mode_of(&file);
    set_mode(&file, sealed | 0o200);
    fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(b"x")
        .unwrap();
    set_mode(&file, sealed);
    let (root, reason) = refusal(run(&fixture));
    assert_eq!(root, "knowledge");
    assert_eq!(reason, Reason::BackupMismatch("index.md".into()));
    assert_old_roots_authoritative(&fixture, &before);
}

#[tokio::test]
async fn a_sealed_backup_with_unchanged_bytes_and_a_write_bit_left_set_is_a_mismatch() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let backup = crashed_with_sealed_backup(&fixture).await;
    let file = backup.join("knowledge/index.md");
    set_mode(&file, mode_of(&file) | 0o200);
    let (root, reason) = refusal(run(&fixture));
    assert_eq!(root, "knowledge");
    assert_eq!(reason, Reason::BackupMismatch("index.md".into()));
    assert_old_roots_authoritative(&fixture, &before);
}

fn plant(path: &Path, content: &[u8]) {
    if content.is_empty() {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("keep.txt"), b"foreign bytes").unwrap();
    } else {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

fn tree(path: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    if fs::symlink_metadata(path).unwrap().is_dir() {
        collect(path, path.parent().unwrap(), &mut found);
    } else {
        found.insert(
            path.file_name().unwrap().to_string_lossy().into_owned(),
            sha256(fs::read(path).unwrap()),
        );
    }
    found
}

async fn recovery_leaves_foreign_entries(stage: Stage) {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let control = fixture.base.join(".cutover");
    let rollback = fixture.data.join("memory-rollback");
    let mut planted = vec![
        (control.join("staging-planted"), Vec::new()),
        (
            control.join("staging-planted-file"),
            b"foreign file".to_vec(),
        ),
        (control.join("gen-ffffffffffffffff"), Vec::new()),
        (rollback.join("planted.partial"), Vec::new()),
        (
            rollback.join("planted-file.partial"),
            b"foreign partial".to_vec(),
        ),
    ];
    for (path, content) in &planted {
        plant(path, content);
    }
    let crashed = fixture.cutover().run(&mut |at| {
        if at == stage {
            Err(Interrupted)
        } else {
            Ok(())
        }
    });
    assert!(crashed.is_err());
    let names = |directory: &Path, pattern: &str| {
        fs::read_dir(directory)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(pattern))
            .collect::<Vec<_>>()
    };
    let owned_before = if stage == Stage::Backup {
        names(&rollback, ".partial").len()
    } else {
        names(&control, "staging-").len()
    };
    assert_eq!(owned_before, 3);
    if stage == Stage::Staging {
        let owned = names(&control, "staging-")
            .into_iter()
            .find(|name| !name.starts_with("staging-planted"))
            .unwrap();
        let generation = owned.split('-').nth(1).unwrap().to_owned();
        planted.push((
            control.join(format!("staging-{generation}-ffffffffffffffff")),
            Vec::new(),
        ));
        plant(&planted.last().unwrap().0, &[]);
    }
    let digests = planted
        .iter()
        .map(|(path, _)| tree(path))
        .collect::<Vec<_>>();
    let run = fixture.cutover().run(&mut |_| Ok(())).unwrap();
    assert!(matches!(run.outcome, Outcome::Published { .. }));
    assert_eq!(run.recovered.len(), 1);
    let mut expected = planted
        .iter()
        .map(|(path, _)| {
            let place = if path.starts_with(&control) {
                "control"
            } else {
                "rollback"
            };
            format!("{place}/{}", path.file_name().unwrap().to_string_lossy())
        })
        .collect::<Vec<_>>();
    expected.sort();
    assert_eq!(run.foreign, expected);
    for ((path, _), digest) in planted.iter().zip(&digests) {
        assert_eq!(&tree(path), digest);
    }
    assert_eq!(names(&rollback, ".partial").len(), 2);
    assert_eq!(
        names(&control, "staging-").len(),
        planted
            .iter()
            .filter(|(path, _)| path.starts_with(&control)
                && path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("staging-"))
            .count()
    );
    assert_eq!(fixture.originals(), before);
}

#[tokio::test]
async fn recovery_after_an_interrupted_backup_removes_only_owned_staging_and_reports_foreign_entries()
 {
    recovery_leaves_foreign_entries(Stage::Backup).await;
}

#[tokio::test]
async fn recovery_after_an_interrupted_staging_removes_only_owned_staging_and_reports_foreign_entries()
 {
    recovery_leaves_foreign_entries(Stage::Staging).await;
}

#[tokio::test]
async fn a_foreign_generation_directory_with_the_target_name_blocks_publication_without_being_touched()
 {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    let crashed = fixture.cutover().run(&mut |at| {
        if at == Stage::BeforePublish {
            Err(Interrupted)
        } else {
            Ok(())
        }
    });
    assert!(crashed.is_err());
    let control = fixture.base.join(".cutover");
    let owned = fs::read_dir(&control)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .find(|name| name.starts_with("gen-"))
        .unwrap();
    fs::remove_file(control.join(&owned).join(".owner")).unwrap();
    let digest = tree(&control.join(&owned));
    let (root, reason) = refusal(run(&fixture));
    assert_eq!(root, "base");
    assert_eq!(reason, Reason::ForeignEntry(owned.clone()));
    assert_eq!(tree(&control.join(&owned)), digest);
    assert_old_roots_authoritative_except_generation(&fixture, &before);
}

fn assert_old_roots_authoritative_except_generation(
    fixture: &Fixture,
    before: &BTreeMap<String, String>,
) {
    assert_eq!(&fixture.originals(), before);
    assert_eq!(published(&fixture.base).unwrap(), None);
}

struct Services {
    probes: PathBuf,
    home: PathBuf,
}

impl Drop for Services {
    fn drop(&mut self) {
        let _ = Command::new(self.probes.join("stop.sh"))
            .arg(&self.home)
            .output();
        let mut state = self.home.clone().into_os_string();
        state.push(".attempt-state");
        let _ = fs::remove_dir_all(state);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttemptOutcome {
    Success,
    Rejected,
    UnexpectedError,
    LauncherFailure,
}

impl AttemptOutcome {
    fn label(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Rejected => "rejected_by_fence",
            Self::UnexpectedError => "unexpected_writer_error",
            Self::LauncherFailure => "launcher_failure",
        }
    }
}

#[derive(Debug)]
struct Attempt {
    writer: &'static str,
    scope: &'static str,
    started: u128,
    finished: u128,
    outcome: AttemptOutcome,
    status: Option<i32>,
    error: String,
    wrote: Vec<String>,
    root_after: String,
    concept: String,
    stderr: String,
    stdout: String,
}

fn redact(text: &str, scrub: &[&Path]) -> String {
    let mut text = text.to_owned();
    for path in scrub {
        text = text.replace(&path.display().to_string(), "<scratch>");
    }
    for key in ["HOME", "TMPDIR"] {
        if let Ok(value) = std::env::var(key)
            && value.len() > 1
        {
            text = text.replace(&value, &format!("<{key}>"));
        }
    }
    text.lines()
        .map(|line| {
            let lower = line.to_lowercase();
            if [
                "password",
                "token",
                "secret",
                "api_key",
                "apikey",
                "authorization",
            ]
            .iter()
            .any(|word| lower.contains(word))
            {
                "<redacted-line>"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn classify(status: Option<i32>, value: Option<&serde_json::Value>) -> (AttemptOutcome, String) {
    let Some(value) = value else {
        return (AttemptOutcome::LauncherFailure, String::new());
    };
    let error = value["error"].as_str().unwrap_or_default().to_owned();
    match (status, value["exit"].as_i64()) {
        (Some(0), Some(0)) => (AttemptOutcome::Success, error),
        (Some(3), Some(1)) if error.starts_with("Unsafe memory path") => {
            (AttemptOutcome::Rejected, error)
        }
        (Some(3), Some(1)) => (AttemptOutcome::UnexpectedError, error),
        _ => (AttemptOutcome::LauncherFailure, error),
    }
}

fn probe_attempt(
    probes: &Path,
    epoch: std::time::Instant,
    writer: &'static str,
    scope: &'static str,
    home: &Path,
    workspace: &Path,
) -> Attempt {
    let script = if writer == "native" {
        "attempt.sh"
    } else {
        "attempt-src.sh"
    };
    let started = epoch.elapsed().as_millis();
    let output = Command::new(probes.join(script))
        .args([writer])
        .arg(home)
        .arg(workspace)
        .env("SCOPE", scope)
        .output()
        .unwrap();
    let finished = epoch.elapsed().as_millis();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let value = stdout
        .lines()
        .last()
        .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok());
    let status = output.status.code();
    let (outcome, error) = classify(status, value.as_ref());
    let value = value.unwrap_or_default();
    Attempt {
        writer,
        scope,
        started,
        finished,
        outcome,
        status,
        error,
        wrote: value["wrote_paths"]
            .as_array()
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(|path| path.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        root_after: value["root_after"].as_str().unwrap_or_default().to_owned(),
        concept: value["concept_id"].as_str().unwrap_or_default().to_owned(),
        stderr: redact(&stderr, &[home, workspace, probes]),
        stdout: redact(&stdout, &[home, workspace, probes]),
    }
}

fn prepare_probes(probes: &Path) {
    let output = Command::new(probes.join("prepare-src.sh"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "probe preparation failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn append_log(log: &Option<String>, lines: &[serde_json::Value]) {
    let Some(log) = log else { return };
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(log)
        .unwrap();
    for line in lines {
        writeln!(file, "{line}").unwrap();
    }
}

fn attempt_record(round: usize, phase: &str, attempt: &Attempt) -> serde_json::Value {
    serde_json::json!({
        "round": round, "phase": phase, "writer": attempt.writer, "scope": attempt.scope,
        "started_ms": attempt.started, "finished_ms": attempt.finished,
        "outcome": attempt.outcome.label(), "status": attempt.status,
        "error": attempt.error, "wrote": attempt.wrote, "root_after": attempt.root_after,
        "stderr": attempt.stderr,
    })
}

#[test]
#[ignore = "drives the previous writers; needs CUTOVER_WRITER_PROBES"]
fn previous_bun_and_meeting_writers_write_before_the_fence_and_are_rejected_after_it() {
    let probes = PathBuf::from(std::env::var("CUTOVER_WRITER_PROBES").unwrap());
    let log = std::env::var("CUTOVER_DIRECT_LOG").ok();
    prepare_probes(&probes);
    let epoch = std::time::Instant::now();
    let mut env_keys = std::env::vars().map(|(key, _)| key).collect::<Vec<_>>();
    env_keys.push("SCOPE".into());
    env_keys.sort();
    for writer in ["bun", "meeting"] {
        for scope in ["knowledge", "repository"] {
            let fixture = Fixture::build(".local/share/ycoding", true);
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(fixture.populate());
            let home = fixture.path.clone();
            let workspace = fixture.path.join("workspace");
            let origin = if scope == "knowledge" {
                fixture.origin_knowledge()
            } else {
                fixture.origin_repository()
            };
            let before = probe_attempt(&probes, epoch, writer, scope, &home, &workspace);
            let before_state = state_of(&origin);
            fs::rename(&origin, origin.with_extension("retained")).unwrap();
            fs::write(&origin, "stand-in\n").unwrap();
            let after = probe_attempt(&probes, epoch, writer, scope, &home, &workspace);
            append_log(
                &log,
                &[serde_json::json!({
                    "writer": writer, "scope": scope,
                    "command": format!("{}/{} {writer} <home> <workspace>", "<probes>", "attempt-src.sh"),
                    "env_keys": env_keys, "env_added": {"SCOPE": scope},
                    "before_fence": attempt_record(0, "before", &before),
                    "root_before_fence_attempt": before_state,
                    "after_fence": attempt_record(0, "after", &after),
                })],
            );
            assert_eq!(before.outcome, AttemptOutcome::Success, "{before:?}");
            assert!(!before.wrote.is_empty(), "{before:?}");
            assert_eq!(after.outcome, AttemptOutcome::Rejected, "{after:?}");
            assert_eq!(after.root_after, "file", "{after:?}");
            assert!(after.wrote.is_empty(), "{after:?}");
            assert_eq!(state_of(&origin), "file");
        }
    }
}

fn state_of(path: &Path) -> &'static str {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => "dir",
        Ok(meta) if meta.is_file() => "file",
        Ok(_) => "other",
        Err(_) => "missing",
    }
}

#[test]
#[ignore = "drives the previous writers; needs CUTOVER_WRITER_PROBES and CUTOVER_RACE_ROUNDS"]
fn previous_writers_racing_the_first_use_swap_never_recreate_the_old_path_or_write_into_the_retained_root()
 {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    type Samples = Arc<Mutex<Vec<(u128, usize, &'static str)>>>;
    let probes = PathBuf::from(std::env::var("CUTOVER_WRITER_PROBES").unwrap());
    let rounds = std::env::var("CUTOVER_RACE_ROUNDS")
        .ok()
        .and_then(|rounds| rounds.parse::<usize>().ok())
        .unwrap_or(1);
    let log = std::env::var("CUTOVER_RACE_LOG").ok();
    let failures = std::env::var("CUTOVER_RACE_FAILURES")
        .ok()
        .map(PathBuf::from);
    prepare_probes(&probes);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for round in 0..rounds {
        let fixture = Fixture::build(".local/share/ycoding", true);
        runtime.block_on(fixture.populate());
        let home = fixture.path.clone();
        let workspace = fixture.path.join("workspace");
        let _services = Services {
            probes: probes.clone(),
            home: home.clone(),
        };
        let epoch = std::time::Instant::now();
        let warmup = probe_attempt(&probes, epoch, "native", "knowledge", &home, &workspace);
        assert_eq!(warmup.outcome, AttemptOutcome::Success, "{warmup:?}");
        let origins = [fixture.origin_knowledge(), fixture.origin_repository()];
        let workers = [
            ("native", "knowledge"),
            ("native", "repository"),
            ("bun", "knowledge"),
            ("bun", "repository"),
            ("meeting", "knowledge"),
            ("meeting", "repository"),
        ];
        let stop = Arc::new(AtomicBool::new(false));
        let attempts = Arc::new(Mutex::new(Vec::<Attempt>::new()));
        let samples: Samples = Arc::new(Mutex::new(Vec::new()));
        let mut threads = Vec::new();
        for (writer, scope) in workers {
            let (stop, attempts) = (stop.clone(), attempts.clone());
            let (probes, home, workspace) = (probes.clone(), home.clone(), workspace.clone());
            let failures = failures.clone();
            threads.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let attempt = probe_attempt(&probes, epoch, writer, scope, &home, &workspace);
                    if attempt.outcome == AttemptOutcome::LauncherFailure {
                        stop.store(true, Ordering::Relaxed);
                        if let Some(failures) = &failures {
                            fs::create_dir_all(failures).unwrap();
                            let mut record = attempt_record(round, "launcher", &attempt);
                            record["stdout"] = attempt.stdout.clone().into();
                            fs::write(
                                failures.join(format!(
                                    "round{round}-{writer}-{scope}-{}.json",
                                    attempt.started
                                )),
                                serde_json::to_vec_pretty(&record).unwrap(),
                            )
                            .unwrap();
                        }
                    }
                    attempts.lock().unwrap().push(attempt);
                }
            }));
        }
        {
            let (stop, samples, origins) = (stop.clone(), samples.clone(), origins.clone());
            threads.push(std::thread::spawn(move || {
                let mut last = [""; 2];
                while !stop.load(Ordering::Relaxed) {
                    for (index, origin) in origins.iter().enumerate() {
                        let state = state_of(origin);
                        if state != last[index] {
                            last[index] = state;
                            samples.lock().unwrap().push((
                                epoch.elapsed().as_millis(),
                                index,
                                state,
                            ));
                        }
                    }
                    std::thread::sleep(Duration::from_micros(40));
                }
            }));
        }
        std::thread::sleep(Duration::from_secs(4));
        let trigger = fixture.reopen();
        let began = epoch.elapsed().as_millis();
        trigger.list(Scope::Knowledge, None, None).unwrap();
        let returned = epoch.elapsed().as_millis();
        assert_eq!(trigger.migration_refusal(), None);
        let swap_times = |samples: &Samples| {
            let samples = samples.lock().unwrap();
            [0, 1].map(|index| {
                samples
                    .iter()
                    .find(|(_, root, state)| *root == index && *state == "file")
                    .map(|(at, _, _)| *at)
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(150);
        loop {
            let swapped = swap_times(&samples);
            let satisfied = swapped.iter().all(Option::is_some) && {
                let attempts = attempts.lock().unwrap();
                workers.iter().all(|(writer, scope)| {
                    let index = usize::from(*scope == "repository");
                    attempts
                        .iter()
                        .filter(|attempt| {
                            attempt.writer == *writer
                                && attempt.scope == *scope
                                && Some(attempt.started) > swapped[index]
                        })
                        .count()
                        >= 2
                })
            };
            if satisfied || stop.load(Ordering::Relaxed) || std::time::Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        stop.store(true, Ordering::Relaxed);
        for thread in threads {
            thread.join().unwrap();
        }
        let attempts = attempts.lock().unwrap();
        let invalid = attempts
            .iter()
            .filter(|attempt| attempt.outcome == AttemptOutcome::LauncherFailure)
            .count();
        if invalid > 0 {
            let records = attempts
                .iter()
                .map(|attempt| attempt_record(round, "invalid-run", attempt))
                .collect::<Vec<_>>();
            append_log(&log, &records);
        }
        assert_eq!(
            invalid, 0,
            "race run invalid: {invalid} launcher failure(s); see CUTOVER_RACE_FAILURES"
        );
        let swapped = swap_times(&samples).map(|at| at.expect("the swap was never observed"));
        let samples = samples.lock().unwrap();
        let mut lines = Vec::new();
        let (mut before, mut straddling, mut after) = (0, 0, 0);
        let mut violations = Vec::new();
        for attempt in attempts.iter() {
            let index = usize::from(attempt.scope == "repository");
            let phase = if attempt.started > swapped[index] {
                "after"
            } else if attempt.finished > swapped[index] {
                "straddling"
            } else {
                "before"
            };
            match phase {
                "after" => {
                    after += 1;
                    if attempt.outcome != AttemptOutcome::Rejected
                        || !attempt.wrote.is_empty()
                        || attempt.root_after != "file"
                    {
                        violations.push(format!("{attempt:?}"));
                    }
                }
                "straddling" => straddling += 1,
                _ => before += 1,
            }
            lines.push(attempt_record(round, phase, attempt));
        }
        for index in 0..2 {
            let states = samples
                .iter()
                .filter(|(_, root, _)| *root == index)
                .map(|(_, _, state)| *state)
                .collect::<Vec<_>>();
            assert!(
                !states.contains(&"missing") && !states.contains(&"other"),
                "{states:?}"
            );
            let first_file = states.iter().position(|state| *state == "file").unwrap();
            assert!(
                states[first_file..].iter().all(|state| *state == "file"),
                "{states:?}"
            );
            assert!(
                states[..first_file].iter().all(|state| *state == "dir"),
                "{states:?}"
            );
        }
        let directory = published(&fixture.base)
            .unwrap()
            .expect("first use must publish");
        let mut migrated = BTreeMap::new();
        for label in [
            "knowledge".to_owned(),
            format!("repository/{}", fixture.repo),
        ] {
            let mut inside = BTreeMap::new();
            collect(
                &directory.join(&label),
                &directory.join(&label),
                &mut inside,
            );
            for (path, hash) in inside {
                migrated.insert(format!("{label}/{path}"), hash);
            }
        }
        let retained = fixture.originals();
        assert_eq!(migrated, retained);
        for attempt in attempts
            .iter()
            .filter(|attempt| attempt.started > swapped[usize::from(attempt.scope == "repository")])
        {
            let file = format!("{}.md", attempt.concept);
            assert!(
                !retained.keys().any(|key| key.ends_with(&file)),
                "a post-swap write reached the retained root or the generation: {attempt:?}"
            );
        }
        lines.push(serde_json::json!({
            "round": round, "summary": true, "attempts_before": before, "attempts_straddling": straddling,
            "attempts_after": after, "swapped_ms": swapped, "first_use_began_ms": began,
            "first_use_returned_ms": returned,
            "origin_state_changes": samples.iter().map(|(at, root, state)| serde_json::json!([at, root, state])).collect::<Vec<_>>(),
            "published": true, "retained_equals_generation": true,
            "no_post_swap_write_in_retained_or_generation": true,
        }));
        let mut counts = BTreeMap::new();
        for attempt in attempts.iter() {
            *counts.entry(attempt.outcome.label()).or_insert(0) += 1;
        }
        lines.push(serde_json::json!({ "round": round, "outcome_counts": counts }));
        append_log(&log, &lines);
        assert!(
            violations.is_empty(),
            "previous writers were not all rejected after the swap: {violations:#?}"
        );
    }
}

fn first_use_artifacts(fixture: &Fixture) -> (u64, u64, u64) {
    use std::os::unix::fs::MetadataExt;
    let ino = |path: PathBuf| fs::symlink_metadata(path).unwrap().ino();
    let backup = fs::read_dir(fixture.data.join("memory-rollback"))
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .path();
    (
        ino(fixture.base.join(".cutover/intent")),
        ino(published(&fixture.base).unwrap().unwrap()),
        ino(backup),
    )
}

#[tokio::test]
async fn the_first_use_of_a_reopened_store_migrates_and_publishes_before_serving_a_read() {
    let fixture = Fixture::new().await;
    let before = fixture.originals();
    assert_eq!(published(&fixture.base).unwrap(), None);
    let opened = fixture.reopen();
    let read = opened.read(Scope::Repository, "build/rules").unwrap();
    assert_eq!(read.id, "build/rules");
    let directory = published(&fixture.base).unwrap().unwrap();
    assert!(fixture.origin_knowledge().is_file() && fixture.origin_repository().is_file());
    assert_eq!(fixture.originals(), before);
    assert_eq!(opened.migration_refusal(), None);
    assert!(
        opened
            .status(Scope::Repository)
            .unwrap()
            .root
            .starts_with(&directory)
    );
    assert_eq!(opened.list(Scope::Repository, None, None).unwrap().total, 2);
    let journal = fs::read_to_string(fixture.base.join(".cutover/journal")).unwrap();
    assert_eq!(
        journal
            .lines()
            .filter(|line| line.contains("\"event\":\"begin\""))
            .count(),
        2
    );
}

#[tokio::test]
async fn a_later_open_verifies_the_committed_generation_without_importing_again() {
    let fixture = Fixture::new().await;
    fixture
        .reopen()
        .list(Scope::Repository, None, None)
        .unwrap();
    let first = first_use_artifacts(&fixture);
    let journal = fs::read(fixture.base.join(".cutover/journal")).unwrap();
    let again = fixture.reopen();
    assert_eq!(again.list(Scope::Repository, None, None).unwrap().total, 2);
    assert_eq!(
        again.read(Scope::Knowledge, "testing/shared").unwrap().id,
        "testing/shared"
    );
    assert_eq!(first_use_artifacts(&fixture), first);
    assert_eq!(
        fs::read(fixture.base.join(".cutover/journal")).unwrap(),
        journal
    );
    assert_eq!(again.migration_refusal(), None);
}

#[tokio::test]
async fn a_refused_first_use_keeps_the_old_roots_readable_and_refuses_writes_with_a_typed_error() {
    let fixture = Fixture::new().await;
    let stray = fixture.base.join("repository/not-a-repository");
    fs::create_dir(&stray).unwrap();
    let before = fixture.originals();
    let opened = fixture.reopen();
    assert_eq!(
        opened.read(Scope::Repository, "build/rules").unwrap().id,
        "build/rules"
    );
    assert_eq!(opened.list(Scope::Repository, None, None).unwrap().total, 2);
    let refusal = opened.migration_refusal().unwrap();
    assert_eq!(refusal.root, "repository/not-a-repository");
    assert_eq!(
        refusal.reason,
        Reason::Unsupported("repository/not-a-repository".into())
    );
    let written = opened
        .write(
            Scope::Repository,
            "build/blocked",
            "---\ntype: Decision\ntitle: Blocked\n---\nRefused.\n",
            None,
            false,
        )
        .await;
    let Err(Error::Migration(error)) = written else {
        panic!("expected a typed migration refusal, got {written:?}");
    };
    assert_eq!(error, refusal);
    let message = Error::Migration(error).to_string();
    assert!(
        message.contains("repository/not-a-repository") && message.contains("cannot be migrated")
    );
    assert!(
        opened
            .delete(Scope::Repository, "notes/none", "x")
            .await
            .is_err()
    );
    assert_eq!(published(&fixture.base).unwrap(), None);
    assert!(!fixture.base.join(".cutover/intent").exists());
    assert!(fixture.origin_knowledge().is_dir() && fixture.origin_repository().is_dir());
    assert_eq!(fixture.originals(), before);
    assert!(!fixture.repository_root().join("build/blocked.md").exists());
}

#[tokio::test]
async fn an_interrupted_first_use_rolls_back_or_resumes_on_the_next_open() {
    for (stage, occurrence) in [
        (Stage::Intent, 1),
        (Stage::Swapped, 1),
        (Stage::Swapped, 2),
        (Stage::Staging, 1),
        (Stage::BeforePublish, 1),
    ] {
        let fixture = Fixture::new().await;
        let before = fixture.originals();
        let mut seen = 0;
        let crashed = fixture.store.cut_over_with(&mut |at| {
            if at == stage {
                seen += 1;
                if seen == occurrence {
                    return Err(Interrupted);
                }
            }
            Ok(())
        });
        assert!(crashed.is_err(), "{stage:?} #{occurrence}");
        assert_eq!(published(&fixture.base).unwrap(), None);
        let reopened = fixture.reopen();
        assert_eq!(
            reopened.read(Scope::Repository, "build/rules").unwrap().id,
            "build/rules",
            "{stage:?} #{occurrence}"
        );
        assert!(
            published(&fixture.base).unwrap().is_some(),
            "{stage:?} #{occurrence}"
        );
        assert_eq!(reopened.migration_refusal(), None);
        assert_eq!(fixture.originals(), before);
    }
}

#[tokio::test]
async fn first_use_never_re_enters_the_public_entry_point() {
    let fixture = Fixture::new().await;
    let opened = std::sync::Arc::new(fixture.reopen());
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = opened.clone();
    std::thread::spawn(move || {
        sender
            .send(
                worker
                    .list(Scope::Knowledge, None, None)
                    .map(|listing| listing.total),
            )
            .unwrap();
    });
    let total = receiver
        .recv_timeout(Duration::from_secs(60))
        .expect("first use must complete instead of waiting on itself")
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(opened.migration_refusal(), None);
    let journal = fs::read_to_string(fixture.base.join(".cutover/journal")).unwrap();
    assert_eq!(
        journal
            .lines()
            .filter(|line| line.contains("\"event\":\"begin\""))
            .count(),
        2
    );
    assert!(published(&fixture.base).unwrap().is_some());
}

const LEGACY_ID: &str = "legacy/decision";
const LEGACY_TRASH_ID: &str =
    "trash_d715be44151b8b9b3f3f4860f3cc95b0ab74bd460c869b3429456fa27b608575";
const LEGACY_DIGEST: &str = "9b62ec419f8dfc0815be456d0c3c081ff63242687a2f706968162b4bdc280a9f";

fn legacy_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/legacy-trash")
        .join(name)
}

fn plant_legacy_receipt(fixture: &Fixture) {
    let directory = fixture.repository_root().join("trash");
    fs::create_dir_all(&directory).unwrap();
    for extension in ["md", "json"] {
        let name = format!("{LEGACY_TRASH_ID}.{extension}");
        fs::copy(legacy_fixture(&name), directory.join(&name)).unwrap();
    }
}

fn with_modes(path: &Path) -> BTreeMap<String, String> {
    use std::os::unix::fs::PermissionsExt;
    fn walk(path: &Path, base: &Path, found: &mut BTreeMap<String, String>) {
        let meta = fs::symlink_metadata(path).unwrap();
        let relative = path
            .strip_prefix(base)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let mode = meta.permissions().mode() & 0o7777;
        if path.file_name().is_some_and(|name| name == ".locks") {
            return;
        }
        if meta.is_dir() {
            found.insert(relative, format!("dir {mode:o}"));
            for entry in fs::read_dir(path).unwrap() {
                walk(&entry.unwrap().path(), base, found);
            }
        } else {
            found.insert(
                relative,
                format!("file {mode:o} {}", sha256(fs::read(path).unwrap())),
            );
        }
    }
    let mut found = BTreeMap::new();
    if path.exists() {
        walk(path, path, &mut found);
    }
    found
}

fn retired_evidence(fixture: &Fixture) -> Vec<BTreeMap<String, String>> {
    let control = fixture.base.join(".cutover");
    let mut retained = fs::read_dir(&control)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("retained-"))
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    retained.sort();
    let mut evidence = retained
        .iter()
        .map(|path| with_modes(path))
        .collect::<Vec<_>>();
    evidence.push(with_modes(&fixture.data.join("memory-rollback")));
    evidence
}

async fn published_service(fixture: &Fixture) -> Service {
    assert!(matches!(run(fixture), Outcome::Published { .. }));
    fixture.reopen()
}

fn legacy_listing(service: &Service) -> Vec<(String, String, String)> {
    service
        .trash(Scope::Repository, None, None)
        .unwrap()
        .entries
        .into_iter()
        .filter(|entry| entry.id == LEGACY_ID)
        .map(|entry| (entry.id, entry.trash_id, entry.digest))
        .collect()
}

fn native_trash_count(service: &Service) -> usize {
    service
        .trash(Scope::Repository, None, None)
        .unwrap()
        .entries
        .len()
}

fn active_ids(service: &Service) -> Vec<String> {
    service
        .list(Scope::Repository, None, None)
        .unwrap()
        .concepts
        .into_iter()
        .map(|concept| concept.id)
        .collect()
}

fn legacy_row() -> (String, String, String) {
    (
        LEGACY_ID.to_owned(),
        LEGACY_TRASH_ID.to_owned(),
        LEGACY_DIGEST.to_owned(),
    )
}

#[tokio::test]
async fn native_trash_lists_a_released_bun_receipt_after_the_first_use_publication() {
    let fixture = Fixture::new().await;
    plant_legacy_receipt(&fixture);
    let service = published_service(&fixture).await;

    assert_eq!(legacy_listing(&service), vec![legacy_row()]);
    assert_eq!(native_trash_count(&service), 2);
    let generation = published(&fixture.base).unwrap().unwrap();
    let carried = generation
        .join("repository")
        .join(&fixture.repo)
        .join("trash");
    for extension in ["md", "json"] {
        let name = format!("{LEGACY_TRASH_ID}.{extension}");
        assert_eq!(
            fs::read(carried.join(&name)).unwrap(),
            fs::read(legacy_fixture(&name)).unwrap()
        );
    }
}

#[tokio::test]
async fn a_legacy_receipt_is_never_an_active_concept_before_it_is_restored() {
    let fixture = Fixture::new().await;
    plant_legacy_receipt(&fixture);
    let service = published_service(&fixture).await;

    let ids = active_ids(&service);
    assert!(
        ids.iter()
            .all(|id| id != LEGACY_ID && !id.starts_with("trash/")),
        "{ids:?}"
    );
    assert!(matches!(
        service.read(Scope::Repository, LEGACY_ID),
        Err(Error::NotFound)
    ));
    assert!(service.read(Scope::Repository, LEGACY_TRASH_ID).is_err());
    assert!(
        service
            .read(Scope::Repository, &format!("trash/{LEGACY_TRASH_ID}"))
            .is_err()
    );
    for query in ["retry budget", "three attempts", "legacy", "decision"] {
        let hits = service
            .search(
                Scope::Repository,
                Search {
                    query,
                    limit: None,
                    type_: None,
                    tag: None,
                },
            )
            .unwrap();
        assert!(
            hits.hits
                .iter()
                .all(|hit| hit.summary.id != LEGACY_ID && !hit.summary.id.starts_with("trash/")),
            "{query}"
        );
    }
}

#[tokio::test]
async fn native_restore_recovers_a_legacy_receipt_without_touching_the_retired_originals() {
    let fixture = Fixture::new().await;
    plant_legacy_receipt(&fixture);
    let before_originals = fixture.originals();
    let service = published_service(&fixture).await;
    let before_retired = retired_evidence(&fixture);
    let before_originals_after_swap = fixture.originals();
    assert_eq!(before_originals_after_swap, before_originals);

    let restored = service
        .restore(Scope::Repository, LEGACY_TRASH_ID, LEGACY_DIGEST)
        .await
        .unwrap();
    assert_eq!(restored.id, LEGACY_ID);
    assert_eq!(restored.digest, LEGACY_DIGEST);

    let read = service.read(Scope::Repository, LEGACY_ID).unwrap();
    assert_eq!(read.digest, LEGACY_DIGEST);
    assert_eq!(
        read.content.as_bytes(),
        fs::read(legacy_fixture(&format!("{LEGACY_TRASH_ID}.md"))).unwrap()
    );
    assert_eq!(legacy_listing(&service), Vec::new());
    assert_eq!(native_trash_count(&service), 1);
    for extension in ["md", "json"] {
        let carried = fixture
            .live_generation_file("trash")
            .join(format!("{LEGACY_TRASH_ID}.{extension}"));
        assert!(!carried.exists(), "{carried:?}");
    }

    assert_eq!(fixture.originals(), before_originals);
    assert_eq!(retired_evidence(&fixture), before_retired);
}

#[tokio::test]
async fn a_reopen_after_restoring_a_legacy_receipt_shows_one_active_concept_and_no_receipt() {
    let fixture = Fixture::new().await;
    plant_legacy_receipt(&fixture);
    let service = published_service(&fixture).await;
    service
        .restore(Scope::Repository, LEGACY_TRASH_ID, LEGACY_DIGEST)
        .await
        .unwrap();

    let reopened = fixture.reopen();
    assert_eq!(legacy_listing(&reopened), Vec::new());
    assert_eq!(native_trash_count(&reopened), 1);
    let ids = active_ids(&reopened);
    assert_eq!(
        ids.iter().filter(|id| *id == LEGACY_ID).count(),
        1,
        "{ids:?}"
    );
    assert_eq!(
        reopened.read(Scope::Repository, LEGACY_ID).unwrap().digest,
        LEGACY_DIGEST
    );
    assert!(matches!(
        reopened
            .restore(Scope::Repository, LEGACY_TRASH_ID, LEGACY_DIGEST)
            .await,
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn a_damaged_or_mismatched_legacy_receipt_is_refused_without_any_write() {
    let fixture = Fixture::new().await;
    plant_legacy_receipt(&fixture);
    let damaged = fixture
        .repository_root()
        .join("trash")
        .join(format!("{LEGACY_TRASH_ID}.md"));
    let mut bytes = fs::read(&damaged).unwrap();
    bytes.extend_from_slice(b"tampered\n");
    fs::write(&damaged, bytes).unwrap();
    let service = published_service(&fixture).await;
    let generation = published(&fixture.base).unwrap().unwrap();
    let before = with_modes(&generation);

    assert_eq!(legacy_listing(&service), Vec::new());
    assert_eq!(native_trash_count(&service), 1);
    assert!(
        service
            .trash(Scope::Repository, None, None)
            .unwrap()
            .warnings
            .iter()
            .any(|warning| warning.id == LEGACY_TRASH_ID && warning.code == "unreadable-trash")
    );
    assert!(
        service
            .restore(Scope::Repository, LEGACY_TRASH_ID, LEGACY_DIGEST)
            .await
            .is_err()
    );
    assert!(
        service
            .purge(Scope::Repository, LEGACY_TRASH_ID, LEGACY_DIGEST)
            .await
            .is_err()
    );
    assert_eq!(with_modes(&generation), before);
    assert!(matches!(
        service.read(Scope::Repository, LEGACY_ID),
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn restoring_a_legacy_receipt_with_a_stale_digest_writes_nothing() {
    let fixture = Fixture::new().await;
    plant_legacy_receipt(&fixture);
    let service = published_service(&fixture).await;
    let generation = published(&fixture.base).unwrap().unwrap();
    let before = with_modes(&generation);

    let stale = "0".repeat(64);
    assert!(matches!(
        service
            .restore(Scope::Repository, LEGACY_TRASH_ID, &stale)
            .await,
        Err(Error::StaleContent)
    ));
    assert_eq!(with_modes(&generation), before);
    assert_eq!(legacy_listing(&service), vec![legacy_row()]);
}
