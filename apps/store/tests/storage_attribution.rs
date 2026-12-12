use redb::{
    ReadOnlyDatabase, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition,
};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;
use ycoding_schema::{JsonValue, LosslessString};
use ycoding_store::session::{self, EventTable, NewEvent, SequenceTable};
use ycoding_store::{Catalog, KeyPart, Metadata, Options, Store, TableDeclaration, tuple_key};

#[test]
fn attributes_synthetic_event_storage() {
    const CATALOG: Catalog = Catalog::new(
        1,
        &[
            TableDeclaration::of::<SequenceTable>(),
            TableDeclaration::of::<EventTable>(),
        ],
    );
    let root = std::env::var_os("YCODING_STORAGE_FIXTURE")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join(format!("storage-attribution-{}", std::process::id()));
    let mut directory = fs::DirBuilder::new();
    #[cfg(unix)]
    directory.mode(0o700);
    directory.recursive(false).create(&root).unwrap();
    let path = root.join("events.redb");
    let store =
        Store::initialize(&path, Options::core(), CATALOG, Metadata::new([1; 16], 1)).unwrap();
    store
        .submit(|tx| {
            for (id, data) in [
                ("e", JsonValue::Null),
                ("ee", JsonValue::String("xx".into())),
            ] {
                session::append(
                    tx,
                    &NewEvent {
                        id: id.into(),
                        aggregate_id: "s".into(),
                        created: 1,
                        type_: "t".into(),
                        data,
                    },
                    None,
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();

    let database = ReadOnlyDatabase::open(&path).unwrap();
    let read = database.begin_read().unwrap();
    let open = |name| {
        read.open_table(TableDefinition::<&[u8], &[u8]>::new(name))
            .unwrap()
    };
    let events = open("event");
    let unique = open("event_aggregate_seq_idx");
    let secondary = open("event_aggregate_type_seq_idx");
    let aggregate = LosslessString::from("s");
    let event_type = LosslessString::from("t");
    for (seq, id, expected) in [(0, "e", (6, 48, 15, 49)), (1, "ee", (9, 62, 15, 52))] {
        let primary_key = tuple_key(&[KeyPart::String(&id.into())]);
        let unique_key = tuple_key(&[KeyPart::String(&aggregate), KeyPart::I64(seq)]);
        let secondary_logical = tuple_key(&[
            KeyPart::String(&aggregate),
            KeyPart::String(&event_type),
            KeyPart::I64(seq),
        ]);
        let secondary_key = tuple_key(&[
            KeyPart::Bytes(&secondary_logical),
            KeyPart::Bytes(&primary_key),
        ]);
        let value = events.get(primary_key.as_slice()).unwrap().unwrap();
        let unique_value = unique.get(unique_key.as_slice()).unwrap().unwrap();
        let secondary_value = secondary.get(secondary_key.as_slice()).unwrap().unwrap();
        assert_eq!(unique_value.value(), primary_key);
        assert_eq!(secondary_value.value(), primary_key);
        let (pk, pv, uk, sk) = (
            primary_key.len(),
            value.value().len(),
            unique_key.len(),
            secondary_key.len(),
        );
        assert_eq!((pk, pv, uk, sk), expected);
        let (uv, sv) = (unique_value.value().len(), secondary_value.value().len());
        println!(
            "event seq={seq}: primary={pk}+{pv} B, unique index={uk}+{uv} B, secondary index={sk}+{sv} B (key+value); total={} B",
            pk + pv + uk + uv + sk + sv
        );
    }
    drop((events, unique, secondary));

    let tables = [
        ("event", 2),
        ("event_aggregate_seq_idx", 2),
        ("event_aggregate_type_seq_idx", 2),
        ("event_sequence", 1),
        ("storage_metadata", 7),
    ];
    assert_eq!(read.list_tables().unwrap().count(), tables.len());
    assert!(read.list_multimap_tables().unwrap().next().is_none());
    let mut logical_bytes = 0;
    for (name, rows) in tables {
        let table = open(name);
        assert_eq!(table.len().unwrap(), rows, "{name}");
        let (key_bytes, value_bytes) = table.iter().unwrap().fold((0, 0), |(keys, values), row| {
            let (key, value) = row.unwrap();
            (
                keys + key.value().len() as u64,
                values + value.value().len() as u64,
            )
        });
        let stats = table.stats().unwrap();
        let stored = stats.stored_bytes();
        assert_eq!(stored, key_bytes + value_bytes, "{name}");
        logical_bytes += stored;
        println!(
            "{name}: {rows} rows, logical={key_bytes}+{value_bytes}={stored} B (keys+values), B-tree metadata={} B, fragmentation={} B, leaf/branch pages={}/{}",
            stats.metadata_bytes(),
            stats.fragmented_bytes(),
            stats.leaf_pages(),
            stats.branch_pages()
        );
    }
    read.close().unwrap();
    drop(database);

    let file = fs::metadata(&path).unwrap();
    assert!(file.len() >= logical_bytes);
    println!(
        "file: logical payload={logical_bytes} B; apparent length={} B",
        file.len()
    );
    #[cfg(unix)]
    println!(
        "file: Unix allocation={} × 512 B = {} B",
        file.blocks(),
        file.blocks() * 512
    );

    fs::remove_file(path).unwrap();
    fs::remove_file(root.join("events.redb.storage-budget.lock")).unwrap();
    fs::remove_dir(root).unwrap();
}
