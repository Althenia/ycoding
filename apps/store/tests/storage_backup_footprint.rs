#![cfg(unix)]

use std::{fs, ops::Bound, os::unix::fs::MetadataExt, path::PathBuf};
use ycoding_schema::JsonValue;
use ycoding_store::{
    Metadata, Options, Store, TableSpec, backup,
    native::{self, DatabaseKind},
    session::{self, EventTable, NewEvent},
};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn core_pre_prune_backup_has_one_settled_footprint() {
    let directory = std::env::temp_dir().join(format!(
        "ycoding-storage-backup-footprint-{}",
        std::process::id()
    ));
    fs::create_dir(&directory).unwrap();
    let scratch = Scratch(directory);
    let path = scratch.0.join("core.redb");
    let backup_path = backup::path(&path);
    let marker_path = backup::marker(&path);
    let catalog = native::catalog(DatabaseKind::Core);
    let store =
        Store::initialize(&path, Options::core(), catalog, Metadata::new([9; 16], 1)).unwrap();

    for first in (0..128).step_by(16) {
        store
            .submit(move |tx| {
                for id in first..first + 16 {
                    session::append(
                        tx,
                        &NewEvent {
                            id: format!("event-{id:03}").into(),
                            aggregate_id: "fixture-session".into(),
                            created: id,
                            type_: "fixture.recorded".into(),
                            data: JsonValue::String("s".repeat(24 * 1024).into()),
                        },
                        None,
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    }
    let scan = || {
        store
            .snapshot()
            .unwrap()
            .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 129)
            .unwrap()
    };
    let written = scan();
    assert_eq!(written.len(), 128);
    let deleted: Vec<_> = written
        .iter()
        .filter(|event| event.seq % 8 != 7)
        .map(EventTable::primary_key)
        .collect();
    drop(written);
    store
        .submit(move |tx| {
            for key in deleted {
                assert!(tx.delete::<EventTable>(&key)?);
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let live = scan();
    assert!(live.iter().map(|event| event.seq).eq((7..128).step_by(8)));
    let encoded: usize = live
        .iter()
        .map(|event| {
            EventTable::primary_key(event).len() + EventTable::encode(event).unwrap().len()
        })
        .sum();
    eprintln!(
        "Core catalog v{}: {} retained of 128 event rows, {encoded} live encoded event key/value bytes (excludes indexes and other tables)",
        catalog.version,
        live.len(),
    );

    let measure = |stage| {
        let artifacts = [&path, &backup_path, &marker_path].map(|file| {
            let metadata = match fs::metadata(file) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
                Err(error) => panic!("{file:?}: {error}"),
            };
            assert!(metadata.is_file());
            Some((
                (metadata.dev(), metadata.ino()),
                metadata.len(),
                metadata.blocks() * 512,
                metadata.modified().unwrap(),
            ))
        });
        let lock = fs::metadata(scratch.0.join("core.redb.storage-budget.lock")).unwrap();
        assert!(lock.is_file());
        assert_eq!(lock.len(), 0);
        let present: Vec<_> = artifacts.iter().flatten().collect();
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), present.len() + 1);
        let mut identities: Vec<_> = present.iter().map(|file| file.0).collect();
        identities.sort_unstable();
        identities.dedup();
        assert_eq!(identities.len(), present.len());
        let family_apparent: u64 = present.iter().map(|file| file.1).sum();
        let family_allocated: u64 = present.iter().map(|file| file.2).sum();
        let sizes =
            artifacts.map(|file| file.map(|(_, apparent, allocated, _)| (apparent, allocated)));
        eprintln!(
            "{stage}: source={:?} backup={:?} marker={:?} (apparent, allocated); family apparent={family_apparent} allocated={family_allocated}",
            sizes[0], sizes[1], sizes[2],
        );
        artifacts
    };
    let before = measure("after churn, before backup");
    assert!(before[0].unwrap().1 >= encoded as u64);
    assert!(before[1].is_none() && before[2].is_none());
    assert_eq!(
        store.prepare_pruning(1, |_| Ok(u64::MAX)).unwrap(),
        backup::Status::Ready
    );
    let first = measure("after first backup");
    assert_eq!(first[0], before[0]);
    assert!(first[1].unwrap().1 >= encoded as u64);
    assert!(first[2].unwrap().1 > 0);
    assert_eq!(
        store
            .prepare_pruning(2, |_| panic!("prepared backup must not start another copy"))
            .unwrap(),
        backup::Status::Ready
    );
    assert_eq!(measure("after repeat preparation"), first);
    eprintln!("settled artifact sizes only; transient peak not measured");
    store.shutdown().unwrap();
}
