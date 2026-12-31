pub mod filesystem_fixture;

use std::{
    fs,
    path::Path,
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};
use ycoding_core::{
    exec::{
        budgets::{BudgetRegistry, CacheOwner},
        governor::Governor,
        lifecycle::{Registry, ResourceClass},
    },
    resources::{
        memory::{Limits, Options, Repository, Scope, Service},
        recall::{
            error::Error,
            provision::DIMENSIONS,
            semantic::{Config, Embedder, Semantic},
        },
    },
};

static COLLECTION_TEST: Mutex<()> = Mutex::new(());

struct Vectors(mpsc::Sender<usize>);

impl Embedder for Vectors {
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, Error> {
        self.0.send(texts.len()).unwrap();
        Ok(texts
            .iter()
            .map(|text| {
                let flower = text.contains("sunflower") || text.contains("helianthus");
                let mut vector = vec![0.0; DIMENSIONS];
                vector[usize::from(flower)] = 1.0;
                vector
            })
            .collect())
    }
}

#[track_caller]
fn until(mut settled: impl FnMut() -> bool) {
    let started = Instant::now();
    while !settled() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "background retrieval did not settle without a query: watchers={:?}, projection bytes={}",
            Registry::global().metrics(ResourceClass::Watcher),
            BudgetRegistry::global()
                .owner_usage(CacheOwner::PreparedQueries)
                .physical_bytes
        );
        std::thread::park_timeout(Duration::from_millis(10));
    }
}

fn directory_bytes(directory: &Path) -> u64 {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directory_bytes(&path)
            } else {
                fs::metadata(path).unwrap().len()
            }
        })
        .sum()
}

#[cfg(unix)]
struct Rollback(std::path::PathBuf);

#[cfg(unix)]
impl Drop for Rollback {
    fn drop(&mut self) {
        fn open_directories(path: &Path) {
            use std::os::unix::fs::PermissionsExt;
            if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
                return;
            }
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            for entry in fs::read_dir(path).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    open_directories(&entry.path());
                }
            }
        }
        open_directories(&self.0);
    }
}

#[test]
fn a_governor_wait_does_not_lock_the_projection_or_publish_after_revocation() {
    let _exclusive = COLLECTION_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = filesystem_fixture::Fixture::new();
    let service = Service::new(Options {
        home: fixture.0.clone(),
        data: fixture.0.join("data"),
        directory: fixture.0.clone(),
        repository: None,
        limits: Limits::default(),
    })
    .unwrap();
    let scope = Scope::Knowledge;
    let state = service.status(scope).unwrap();
    fs::create_dir_all(&state.root).unwrap();
    let path = state.root.join("cue-recall.md");
    let content = include_str!("../../../docs/okf/cue-recall.md");
    fs::write(&path, content).unwrap();
    let watchers = || Registry::global().metrics(ResourceClass::Watcher).active;
    let before = watchers();
    let (permit, _) = Governor::global()
        .acquire_optional_blocking(Duration::from_millis(1))
        .unwrap();
    let (progress, result) = std::thread::scope(|threads| {
        let cold = threads.spawn(|| service.revision_at(&state));
        until(|| watchers() == before + 1);
        let (send, receive) = mpsc::channel();
        let reader = &service;
        let observer = threads.spawn(move || send.send(reader.retrieval_work(scope)));
        let progress = receive.recv_timeout(Duration::from_secs(2));
        service
            .configure(Limits {
                enabled: false,
                ..Default::default()
            })
            .unwrap();
        drop(permit);
        observer.join().unwrap().unwrap();
        (progress, cold.join().unwrap())
    });
    until(|| watchers() == before);
    assert_eq!(
        progress.expect("reading progress waited for the indexing permit"),
        Default::default()
    );
    assert_eq!(
        result,
        Err(ycoding_core::resources::memory::Error::Disabled)
    );
    assert!(!fixture.0.join("data/recall/index").exists());
    service.configure(Limits::default()).unwrap();
    let current = service.status(scope).unwrap();
    let revision = service.revision_at(&current).unwrap();
    let first = service.retrieval_work(scope);
    assert_eq!((first.scans, first.parsed, first.syncs), (1, 1, 1));
    assert_eq!(service.revision_at(&current).unwrap(), revision);
    assert_eq!(service.retrieval_work(scope).scans, first.scans);
    assert_eq!(fs::read_to_string(path).unwrap(), content);
    drop(service);
    until(|| watchers() == before);
}

#[test]
fn reconciliation_follows_edits_without_queries_and_releases_the_last_shared_owner() {
    let _exclusive = COLLECTION_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = filesystem_fixture::Fixture::new();
    let data = fixture.0.join("data");
    #[cfg(unix)]
    let _rollback = Rollback(data.join("memory-rollback"));
    let common = fixture.0.join("common");
    let paths = [fixture.0.join("one"), fixture.0.join("two")];
    for directory in [&common, &paths[0], &paths[1]] {
        fs::create_dir(directory).unwrap();
    }
    let (sender, vectors) = mpsc::channel();
    let semantic = Semantic::with_embedder(
        Config::new(fixture.0.join("models"), None),
        Box::new(Vectors(sender)),
    );
    let service = |directory: &Path| {
        Service::new(Options {
            home: fixture.0.clone(),
            data: data.clone(),
            directory: directory.into(),
            repository: Some(Repository {
                directory: directory.into(),
                common_directory: common.clone(),
                worktrees: paths.to_vec(),
            }),
            limits: Limits::default(),
        })
        .unwrap()
        .with_semantic(semantic.clone())
    };
    let watchers = || Registry::global().metrics(ResourceClass::Watcher).active;
    let retained = || {
        BudgetRegistry::global()
            .owner_usage(CacheOwner::PreparedQueries)
            .physical_bytes
    };
    let (before, bytes) = (watchers(), retained());
    assert!(semantic.cache().is_empty());
    let scope = Scope::Repository;
    let first = service(&paths[0]);
    let second = service(&paths[1]);
    let state = first.status(scope).unwrap();
    let shared = second.status(scope).unwrap();
    assert_eq!(state.root, shared.root);
    let root = &state.root;
    let unscoped = &semantic;
    let semantic =
        unscoped.scoped(&[b"okf\0".as_slice(), root.as_os_str().as_encoded_bytes()].concat());
    fs::create_dir_all(root).unwrap();
    let note = |marker: &str| {
        format!(
            "---\ntype: Constraint\ntitle: {marker}\n---\nThe {marker} writer holds a unique lease.\n"
        )
    };
    for index in 0..1_000 {
        fs::write(
            root.join(format!("entry-{index}.md")),
            note(&format!("marker-{index}")),
        )
        .unwrap();
    }
    let old = first.revision_at(&state).unwrap();
    assert_eq!(second.revision_at(&shared).unwrap(), old);
    until(|| semantic.pending() == 0);
    assert_eq!(vectors.try_iter().sum::<usize>(), 1_000);
    assert_eq!(semantic.cache().len(), 1_000);
    assert!(unscoped.cache().is_empty());
    assert!(unscoped.scoped(b"skills").cache().is_empty());
    let warm = first.retrieval_work(scope);
    assert_eq!((warm.scans, warm.parsed, warm.syncs), (1, 1_000, 1));
    assert_eq!(
        watchers(),
        before + 1,
        "two linked worktrees need one live reconciliation watch"
    );
    assert!(retained() > bytes);
    for _ in 0..5 {
        assert_eq!(second.revision_at(&shared).unwrap(), old);
    }
    assert_eq!(first.retrieval_work(scope).scans, warm.scans);
    assert_eq!(vectors.try_iter().sum::<usize>(), 0);
    drop(first);
    assert_eq!(watchers(), before + 1);
    let path = root.join("entry-17.md");
    fs::write(&path, note("submarine")).unwrap();
    until(|| second.retrieval_work(scope).projected > warm.projected && semantic.pending() == 0);
    assert_eq!(vectors.try_iter().sum::<usize>(), 1);
    let edited = second.retrieval_work(scope);
    assert_eq!(edited.parsed - warm.parsed, 1);
    assert_eq!(edited.projected - warm.projected, 1);
    assert_eq!(edited.syncs - warm.syncs, 1);
    assert_ne!(second.revision_at(&shared).unwrap(), old);
    let replacement = root.join(".staging");
    fs::write(&replacement, note("sunflower")).unwrap();
    fs::rename(replacement, &path).unwrap();
    until(|| second.retrieval_work(scope).projected > edited.projected && semantic.pending() == 0);
    assert_eq!(vectors.try_iter().sum::<usize>(), 1);
    let verified = second.retrieval_work(scope);
    assert_eq!(
        second.recall_at(&shared, "sunflower").unwrap().hits[0]
            .summary
            .id,
        "entry-17"
    );
    let related = second.recall_at(&shared, "helianthus").unwrap();
    assert_eq!(related.hits.len(), 1);
    assert_eq!(related.hits[0].summary.id, "entry-17");
    assert_eq!(semantic.cache().len(), 1_000);
    assert!(unscoped.cache().is_empty());
    assert!(unscoped.scoped(b"skills").cache().is_empty());
    assert_eq!(second.retrieval_work(scope).scans, verified.scans);
    fs::remove_file(&path).unwrap();
    until(|| second.retrieval_work(scope).syncs > verified.syncs);
    assert_eq!(semantic.cache().len(), 999);
    assert!(
        second
            .recall_at(&shared, "sunflower")
            .unwrap()
            .hits
            .is_empty()
    );
    assert!(
        second
            .recall_at(&shared, "helianthus")
            .unwrap()
            .hits
            .is_empty()
    );
    assert!(directory_bytes(&data.join("recall")) <= 512 * 1024 * 1024);
    assert!(!fixture.0.join("models").exists());
    second
        .configure(Limits {
            enabled: false,
            ..Default::default()
        })
        .unwrap();
    until(|| watchers() == before && retained() == bytes);
    assert!(semantic.cache().is_empty());
    assert!(second.revision_at(&shared).is_err());
    drop(second);
    let mut published = None;
    for _ in 0..3 {
        let reopened = service(&paths[0]);
        let current = reopened.status(scope).unwrap();
        let revision = reopened.revision_at(&current).unwrap();
        let identity = (current.root.clone(), revision);
        assert_eq!(identity, *published.get_or_insert_with(|| identity.clone()));
        assert_eq!(
            reopened.read_at(&current, "entry-18").unwrap().content,
            note("marker-18")
        );
        assert!(!current.root.join("entry-17.md").exists());
        assert_eq!(watchers(), before + 1);
        drop(reopened);
        until(|| watchers() == before && retained() == bytes);
        until(|| semantic.pending() == 0);
        assert!(semantic.cache().is_empty());
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::PermissionsExt;
        let backups = fs::read_dir(data.join("memory-rollback"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(backups.len(), 1);
        let copy = backups[0].join(root.strip_prefix(&state.base).unwrap());
        assert_ne!(published.unwrap().0, *root);
        assert_eq!(fs::metadata(&copy).unwrap().permissions().mode() & 0o222, 0);
        assert_eq!(fs::read_dir(&copy).unwrap().count(), 999);
        assert!(!copy.join("entry-17.md").exists());
        for index in (0..1_000).filter(|&index| index != 17) {
            let saved = copy.join(format!("entry-{index}.md"));
            assert_eq!(
                fs::metadata(&saved).unwrap().permissions().mode() & 0o222,
                0
            );
            assert_eq!(
                fs::read_to_string(saved).unwrap(),
                note(&format!("marker-{index}"))
            );
        }
    }
}
