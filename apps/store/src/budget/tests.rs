mod contract;

use super::*;
use crate::{Error, metadata::commit_error};
use redb::{Durability, ReadableDatabase, ReadableTable, TableDefinition};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Debug)]
struct RejectDuringSync(Backend, Arc<AtomicBool>);

impl StorageBackend for RejectDuringSync {
    fn len(&self) -> Result<u64, BackendError> {
        self.0.len()
    }

    fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), BackendError> {
        self.0.read(offset, out)
    }

    fn set_len(&self, len: u64) -> Result<(), BackendError> {
        self.0.set_len(len)
    }

    fn sync_data(&self) -> Result<(), BackendError> {
        if self.1.swap(false, Ordering::AcqRel) {
            self.0.set_len(self.0.budget.limit + 1)?;
        }
        self.0.sync_data()
    }

    fn write(&self, offset: u64, data: &[u8]) -> Result<(), BackendError> {
        self.0.write(offset, data)
    }

    fn close(&self) -> Result<(), BackendError> {
        self.0.close()
    }

    fn try_lock_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<bool, BackendError> {
        self.0.try_lock_range(start, end)
    }

    fn unlock_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<(), BackendError> {
        self.0.unlock_range(start, end)
    }
}

#[test]
fn exhaustion_at_a_commit_sync_is_uncertain_and_reopen_preserves_history() {
    const ROWS: TableDefinition<u64, u64> = TableDefinition::new("rows");
    let dir = std::env::temp_dir().join(format!("storage-bounds-commit-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("core.redb");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    let budget = Budget::new(&path, 16 * 1024 * 1024).unwrap();
    let committing = Arc::new(AtomicBool::new(false));
    let database = Database::builder()
        .create_with_backend(RejectDuringSync(
            Backend::new(budget.clone(), &path, file).unwrap(),
            Arc::clone(&committing),
        ))
        .unwrap();
    let write = database.begin_write().unwrap();
    write.open_table(ROWS).unwrap().insert(1, 100).unwrap();
    write.commit().unwrap();

    let mut write = database.begin_write().unwrap();
    write.set_durability(Durability::Immediate).unwrap();
    write.set_quick_repair(true);
    write.open_table(ROWS).unwrap().insert(2, 200).unwrap();
    committing.store(true, Ordering::Release);
    let outcome = write.commit().map_err(commit_error);
    let Err(Error::CommitUncertain(redb::CommitError::Storage(redb::StorageError::Io(error)))) =
        outcome
    else {
        panic!("expected uncertain commit after a budget failure, got {outcome:?}");
    };
    assert!(matches!(Error::from(error), Error::StorageBudgetExceeded));
    assert!(database.begin_write().is_err());
    assert!(budget.used().unwrap() <= budget.limit);
    drop(database);

    let database = budget.open(&path, &Database::builder()).unwrap();
    let read = database.begin_read().unwrap();
    let rows = read.open_table(ROWS).unwrap();
    assert_eq!(rows.get(1).unwrap().unwrap().value(), 100);
    assert!(rows.get(2).unwrap().is_none_or(|row| row.value() == 200));
    drop(rows);
    drop(read);
    drop(database);
    fs::remove_dir_all(dir).unwrap();
}
