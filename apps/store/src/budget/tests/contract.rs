use super::super::{Backend, Budget};
use crate::{Error, backup};
use redb::{Database, ReadableDatabase, ReadableTable, StorageBackend, TableDefinition};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        Barrier,
        atomic::{AtomicU64, Ordering},
    },
};

const TABLE: TableDefinition<u64, &[u8]> = TableDefinition::new("history");
const MIB: u64 = 1024 * 1024;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "storage-bounds-canonical-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn database(&self) -> PathBuf {
        self.0.join("core.redb")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn new_file(path: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap()
}

fn new_db(path: &Path, budget: &Budget) -> Database {
    Database::builder()
        .create_with_backend(Backend::new(budget.clone(), path, new_file(path)).unwrap())
        .unwrap()
}

fn assert_exhausted(error: impl Into<Error>) {
    assert!(matches!(error.into(), Error::StorageBudgetExceeded));
}

#[test]
fn primary_and_side_growth_share_one_boundary() {
    let scratch = Scratch::new();
    let path = scratch.database();
    let side = backup::path(&path);
    let budget = Budget::new(&path, 4096).unwrap();
    let main = Backend::new(budget.clone(), &path, new_file(&path)).unwrap();
    let copy = Backend::new(budget.clone(), &side, new_file(&side)).unwrap();
    main.set_len(512).unwrap();
    copy.set_len(512).unwrap();
    let barrier = Barrier::new(2);
    let (main_result, side_result) = std::thread::scope(|scope| {
        let primary = scope.spawn(|| {
            barrier.wait();
            main.set_len(3584)
        });
        barrier.wait();
        let side_result = copy.write(3583, &[9]);
        (primary.join().unwrap(), side_result)
    });
    match (main_result, side_result) {
        (Ok(()), Err(error)) | (Err(error), Ok(())) => assert_exhausted(error),
        result => panic!("expected exactly one growth: {result:?}"),
    }
    assert_eq!(budget.used().unwrap(), 4096);
    assert_eq!(main.len().unwrap() + copy.len().unwrap(), 4096);
    assert_exhausted(main.write(main.len().unwrap(), &[1]).unwrap_err());
    main.write(0, &[1]).unwrap();
}

#[test]
fn existing_backup_over_budget_preserves_reads_and_blocks_admission() {
    let scratch = Scratch::new();
    let path = scratch.database();
    let backup = backup::path(&path);
    {
        let budget = Budget::new(&path, 16 * MIB).unwrap();
        let database = new_db(&path, &budget);
        let write = database.begin_write().unwrap();
        write
            .open_table(TABLE)
            .unwrap()
            .insert(1, b"retained".as_slice())
            .unwrap();
        write.commit().unwrap();
    }
    new_file(&backup).set_len(MIB).unwrap();
    let budget = Budget::new(&path, MIB).unwrap();
    assert_exhausted(budget.admit().unwrap_err());
    let database = budget.open(&path, &Database::builder()).unwrap();
    let read = database.begin_read().unwrap();
    assert_eq!(
        read.open_table(TABLE)
            .unwrap()
            .get(1)
            .unwrap()
            .unwrap()
            .value(),
        b"retained"
    );
    assert_eq!(fs::metadata(backup).unwrap().len(), MIB);
}

#[test]
fn rejected_redb_growth_reopens_with_committed_history() {
    let scratch = Scratch::new();
    let path = scratch.database();
    let budget = Budget::new(&path, 2 * MIB).unwrap();
    let database = new_db(&path, &budget);
    let write = database.begin_write().unwrap();
    write
        .open_table(TABLE)
        .unwrap()
        .insert(1, b"retained".as_slice())
        .unwrap();
    write.commit().unwrap();
    let write = database.begin_write().unwrap();
    let payload = vec![3_u8; 8 * MIB as usize];
    let attempt = write
        .open_table(TABLE)
        .unwrap()
        .insert(2, payload.as_slice())
        .map(|_| ());
    let Err(redb::StorageError::Io(error)) = attempt else {
        panic!("expected rejection before commit, got {attempt:?}");
    };
    assert_exhausted(error);
    assert!(write.abort().is_err());
    assert!(database.begin_write().is_err());
    assert!(budget.used().unwrap() <= 2 * MIB);
    drop(database);

    let reopened = budget.open(&path, &Database::builder()).unwrap();
    let read = reopened.begin_read().unwrap();
    let rows = read.open_table(TABLE).unwrap();
    assert_eq!(rows.get(1).unwrap().unwrap().value(), b"retained");
    assert!(rows.get(2).unwrap().is_none());
}

#[test]
fn redb_compaction_releases_budget_and_preserves_remaining_rows() {
    let scratch = Scratch::new();
    let path = scratch.database();
    let limit = 64 * MIB;
    let budget = Budget::new(&path, limit).unwrap();
    let mut database = new_db(&path, &budget);
    let payload = vec![8_u8; MIB as usize / 4];
    let write = database.begin_write().unwrap();
    {
        let mut rows = write.open_table(TABLE).unwrap();
        for key in 1..=32 {
            rows.insert(key, payload.as_slice()).unwrap();
        }
        rows.insert(33, b"retained".as_slice()).unwrap();
    }
    write.commit().unwrap();
    let high_water = budget.used().unwrap();
    assert!(high_water <= limit);
    let write = database.begin_write().unwrap();
    {
        let mut rows = write.open_table(TABLE).unwrap();
        for key in 1..=32 {
            rows.remove(key).unwrap();
        }
    }
    write.commit().unwrap();
    database.compact(redb::CompactionMode::Maximum).unwrap();
    assert!(budget.used().unwrap() < high_water);
    drop(database);
    let reopened = budget.open(&path, &Database::builder()).unwrap();
    let read = reopened.begin_read().unwrap();
    let rows = read.open_table(TABLE).unwrap();
    assert!(rows.get(1).unwrap().is_none());
    assert_eq!(rows.get(33).unwrap().unwrap().value(), b"retained");
}

#[test]
fn existing_open_uses_redb_lock_and_never_initializes_an_empty_file() {
    let scratch = Scratch::new();
    let path = scratch.database();
    let budget = Budget::new(&path, 16 * MIB).unwrap();
    assert!(
        matches!(budget.open(&path, &Database::builder()), Err(Error::Storage(redb::Error::Io(error))) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(!path.exists());
    let file = new_file(&path);
    assert!(
        matches!(budget.open(&path, &Database::builder()), Err(Error::Storage(redb::Error::Io(error))) if error.kind() == io::ErrorKind::InvalidData)
    );
    assert_eq!(file.metadata().unwrap().len(), 0);
    let database = Database::builder()
        .create_with_backend(Backend::new(budget.clone(), &path, file).unwrap())
        .unwrap();
    assert!(matches!(
        budget.open(&path, &Database::builder()),
        Err(Error::Storage(redb::Error::DatabaseAlreadyOpen))
    ));
    drop(database);
    budget.open(&path, &Database::builder()).unwrap();
}

#[cfg(unix)]
#[test]
fn budget_refuses_symlinked_side_members() {
    let scratch = Scratch::new();
    let path = scratch.database();
    let copy = backup::path(&path);
    let budget = Budget::new(&path, MIB).unwrap();
    new_file(&path).set_len(4096).unwrap();
    std::os::unix::fs::symlink(&path, &copy).unwrap();
    assert_eq!(
        budget.used().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn contains_admits_only_versioned_upgrade_backup_names() {
    let scratch = Scratch::new();
    let path = scratch.database();
    let budget = Budget::new(&path, MIB).unwrap();
    let sibling = |suffix: &str| {
        let mut name = budget.root.file_name().unwrap().to_os_string();
        name.push(suffix);
        budget.root.with_file_name(name)
    };
    assert!(budget.contains(&sibling(".pre-upgrade-v5-backup")));
    assert!(budget.contains(&sibling(".pre-upgrade-v5-backup.tmp-1-2")));
    assert!(!budget.contains(&sibling(".pre-upgrade-vX-backup")));
    assert!(!budget.contains(&sibling(".pre-upgrade-v-backup")));
}

#[test]
fn budget_counts_hard_links_once() {
    let scratch = Scratch::new();
    let path = scratch.database();
    let copy = backup::path(&path);
    let budget = Budget::new(&path, MIB).unwrap();
    new_file(&path).set_len(4096).unwrap();
    fs::hard_link(path, copy).unwrap();
    assert_eq!(budget.used().unwrap(), 4096);
}

#[test]
fn a_backend_refuses_growth_after_its_file_is_replaced() {
    let scratch = Scratch::new();
    let path = scratch.database();
    let budget = Budget::new(&path, 4096).unwrap();
    let backend = Backend::new(budget, &path, new_file(&path)).unwrap();
    backend.set_len(1024).unwrap();
    let moved = scratch.0.join("moved.redb");
    fs::rename(&path, &moved).unwrap();
    new_file(&path);
    assert!(backend.set_len(2048).is_err());
    assert!(backend.write(0, &[1]).is_err());
    assert_eq!(fs::metadata(moved).unwrap().len(), 1024);
    assert_eq!(fs::metadata(path).unwrap().len(), 0);
}
