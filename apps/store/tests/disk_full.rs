use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use ycoding_store::{
    Catalog, DISK_FLOOR_BYTES, DISK_RESERVE_BYTES, Error, KeyPart, Metadata, Options, Receipt,
    Store, TableDeclaration,
    resources::{Sequence, SequenceTable},
    tuple_key,
};

const CATALOG: Catalog = Catalog::new(1, &[TableDeclaration::of::<SequenceTable>()]);

fn row(name: &str) -> Sequence {
    Sequence {
        name: name.into(),
        high_water: 7,
    }
}

fn present(store: &Store, name: &str) -> bool {
    store
        .snapshot()
        .unwrap()
        .get::<SequenceTable>(&tuple_key(&[KeyPart::String(&name.into())]))
        .unwrap()
        .is_some()
}

fn settled(receipt: Result<Receipt<()>, Error>) -> Result<(), Error> {
    receipt.unwrap().wait()
}

#[test]
fn a_low_disk_refuses_writes_by_kind_without_fencing_the_store() {
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([31; 16], 1)).unwrap();
    let free = Arc::new(AtomicU64::new(DISK_RESERVE_BYTES));
    let reading = free.clone();
    store
        .client()
        .require_free_space(move || Some(reading.load(Ordering::SeqCst)));
    settled(store.submit(|tx| SequenceTable::insert(tx, &row("enough")))).unwrap();

    free.store(DISK_RESERVE_BYTES - 1, Ordering::SeqCst);
    for refused in [
        settled(store.submit(|tx| SequenceTable::insert(tx, &row("growth")))),
        settled(store.submit_background(|tx| SequenceTable::insert(tx, &row("background")))),
    ] {
        assert!(matches!(refused, Err(Error::DiskFull)));
    }
    assert_eq!(
        Error::DiskFull.to_string(),
        "Not sent: less than 256 MB free on this disk. Free some space, then send again."
    );
    settled(store.submit_closing(|tx| SequenceTable::insert(tx, &row("closing")))).unwrap();
    settled(store.submit_reclaim(|tx| SequenceTable::insert(tx, &row("reclaim")))).unwrap();
    settled(store.submit_deletion(|tx| SequenceTable::insert(tx, &row("deletion")))).unwrap();

    free.store(DISK_FLOOR_BYTES - 1, Ordering::SeqCst);
    for refused in [
        settled(store.submit_closing(|tx| SequenceTable::insert(tx, &row("late-closing")))),
        settled(store.submit_reclaim(|tx| SequenceTable::insert(tx, &row("late-reclaim")))),
        settled(store.submit_deletion(|tx| SequenceTable::insert(tx, &row("late-deletion")))),
    ] {
        assert!(matches!(refused, Err(Error::DiskFull)));
    }

    assert!(!store.is_fenced());
    free.store(DISK_RESERVE_BYTES, Ordering::SeqCst);
    settled(store.submit(|tx| SequenceTable::insert(tx, &row("after")))).unwrap();
    for name in ["enough", "closing", "reclaim", "deletion", "after"] {
        assert!(present(&store, name), "{name}");
    }
    for name in [
        "growth",
        "background",
        "late-closing",
        "late-reclaim",
        "late-deletion",
    ] {
        assert!(!present(&store, name), "{name}");
    }
}

#[test]
fn space_that_is_reported_but_cannot_be_written_refuses_without_fencing_the_store() {
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([32; 16], 1)).unwrap();
    let writable = Arc::new(AtomicU64::new(0));
    let reading = writable.clone();
    store
        .client()
        .require_usable_space(move || reading.load(Ordering::SeqCst) == 1);
    store
        .client()
        .require_free_space(|| Some(DISK_FLOOR_BYTES + 90 * 1024));

    for refused in [
        settled(store.submit_closing(|tx| SequenceTable::insert(tx, &row("closing")))),
        settled(store.submit_reclaim(|tx| SequenceTable::insert(tx, &row("reclaim")))),
        settled(store.submit_deletion(|tx| SequenceTable::insert(tx, &row("deletion")))),
    ] {
        assert!(matches!(refused, Err(Error::DiskFull)));
    }
    assert!(!store.is_fenced());

    writable.store(1, Ordering::SeqCst);
    settled(store.submit_closing(|tx| SequenceTable::insert(tx, &row("later")))).unwrap();
    assert!(present(&store, "later"));
    for name in ["closing", "reclaim", "deletion"] {
        assert!(!present(&store, name), "{name}");
    }
}
