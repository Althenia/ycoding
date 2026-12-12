use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use ycoding_store::{Catalog, Error, Metadata, Options, Store, native, upgrade};

struct Fixture(PathBuf);

impl Fixture {
    fn new(catalog: Catalog) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ycoding-startup-store-errors-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        let mut directory = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.recursive(false).create(&path).unwrap();
        let fixture = Self(path);
        Store::initialize(
            fixture.database(),
            Options::core(),
            catalog,
            Metadata::new([29; 16], 1),
        )
        .unwrap()
        .shutdown()
        .unwrap();
        fixture
    }

    fn database(&self) -> PathBuf {
        self.0.join("core.redb")
    }

    fn retained(&self) -> (Vec<u8>, BTreeSet<OsString>) {
        let entries = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        (fs::read(self.database()).unwrap(), entries)
    }

    fn rejected_preparation(&self) -> Error {
        let before = self.retained();
        let error = upgrade::core(&self.database(), Options::core(), |_| {
            panic!("an incompatible or damaged source must not reach the backup space check")
        })
        .unwrap_err();
        assert_eq!(self.retained(), before);
        error
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn core_catalog() -> Catalog {
    native::catalog(native::DatabaseKind::Core)
}

fn set_redb_slot_versions(fixture: &Fixture, version: u8) {
    const FIRST_SLOT_VERSION: usize = 64;
    const SECOND_SLOT_VERSION: usize = 192;
    let path = fixture.database();
    let mut bytes = fs::read(&path).unwrap();
    for offset in [FIRST_SLOT_VERSION, SECOND_SLOT_VERSION] {
        assert_eq!(bytes[offset], 3);
        bytes[offset] = version;
    }
    fs::write(path, bytes).unwrap();
}

#[test]
fn recognized_older_redb_format_requires_a_physical_upgrade() {
    let fixture = Fixture::new(core_catalog());
    set_redb_slot_versions(&fixture, 2);

    let error = fixture.rejected_preparation();

    assert!(
        matches!(error, Error::Storage(redb::Error::UpgradeRequired(2))),
        "{error:?}"
    );
}

#[test]
fn unknown_core_catalog_is_not_a_redb_format_error() {
    let fixture = Fixture::new(Catalog::EMPTY);

    let error = fixture.rejected_preparation();

    assert!(
        matches!(error, Error::Incompatible("unknown store catalog")),
        "{error:?}"
    );
}

#[test]
fn damaged_redb_geometry_is_reported_as_corruption() {
    const PAGE_SIZE_OFFSET: usize = 12;
    let fixture = Fixture::new(core_catalog());
    let path = fixture.database();
    let mut bytes = fs::read(&path).unwrap();
    let page_size = &mut bytes[PAGE_SIZE_OFFSET..PAGE_SIZE_OFFSET + 4];
    assert_ne!(page_size, &[0; 4]);
    page_size.fill(0);
    fs::write(path, bytes).unwrap();

    let error = fixture.rejected_preparation();

    assert!(
        matches!(error, Error::Storage(redb::Error::Corrupted(_))),
        "{error:?}"
    );
}

#[test]
fn future_redb_format_has_the_same_error_variant_as_corruption() {
    let fixture = Fixture::new(core_catalog());
    set_redb_slot_versions(&fixture, 4);

    let error = fixture.rejected_preparation();

    assert!(
        matches!(error, Error::Storage(redb::Error::Corrupted(_))),
        "{error:?}"
    );
}

#[cfg(unix)]
#[test]
fn startup_backup_distinguishes_filesystem_headroom_from_store_budget() {
    use std::{
        fs::OpenOptions,
        io::{Read, Write},
        os::unix::fs::MetadataExt,
    };

    const STORE_BUDGET: u64 = 64 * 1024 * 1024 * 1024;
    const SPARSE_PROBE_BYTES: u64 = 1024 * 1024;
    const BALLAST_SENTINEL: &[u8] = b"startup budget fixture";
    const POST_V5_TABLES: &[&str] = &[
        "usage_fact",
        "usage_fact_backfill",
        "consumer_cursor",
        "workspace_view",
        "workspace_view_source",
        "external_invocation",
        "session_admission_receipt",
        "session_attachment_retirement",
        "provider_quota_snapshot",
        "provider_quota_sample",
    ];
    let tables = core_catalog()
        .tables()
        .iter()
        .copied()
        .filter(|table| !POST_V5_TABLES.contains(&table.name))
        .collect::<Vec<_>>();
    let fixture = Fixture::new(Catalog::new(5, tables.leak()));
    let path = fixture.database();
    let before = fixture.retained();
    let database_len = before.0.len() as u64;
    let required_free = database_len + ycoding_store::backup::HEADROOM_BYTES;

    let filesystem = upgrade::core(&path, Options::core(), |directory| {
        assert_eq!(Some(directory), path.parent());
        Ok(required_free - 1)
    })
    .unwrap_err();
    assert!(
        matches!(
            filesystem,
            Error::Domain {
                kind: "backup_space",
                ..
            }
        ),
        "{filesystem:?}"
    );
    assert_eq!(fixture.retained(), before);

    let ballast_path = fixture.0.join("core.redb.tmp-startup-fixture-ballast");
    let ballast_len = STORE_BUDGET - database_len;
    let mut ballast = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&ballast_path)
        .unwrap();
    ballast.write_all(BALLAST_SENTINEL).unwrap();
    ballast.set_len(SPARSE_PROBE_BYTES).unwrap();
    assert!(
        ballast.metadata().unwrap().blocks() * 512 < SPARSE_PROBE_BYTES,
        "startup fixture requires a sparse filesystem"
    );
    ballast.set_len(ballast_len).unwrap();
    drop(ballast);
    assert!(fs::metadata(&ballast_path).unwrap().blocks() * 512 < SPARSE_PROBE_BYTES);
    let before = fixture.retained();
    let probes = AtomicU64::new(0);

    let application = upgrade::core(&path, Options::core(), |directory| {
        assert_eq!(Some(directory), path.parent());
        probes.fetch_add(1, Ordering::Relaxed);
        Ok(required_free)
    })
    .unwrap_err();

    assert_eq!(probes.load(Ordering::Relaxed), 1);
    assert!(
        matches!(application, Error::StorageBudgetExceeded),
        "{application:?}"
    );
    assert_eq!(fixture.retained(), before);
    let mut ballast = fs::File::open(ballast_path).unwrap();
    assert_eq!(ballast.metadata().unwrap().len(), ballast_len);
    let mut header = [0; BALLAST_SENTINEL.len()];
    ballast.read_exact(&mut header).unwrap();
    assert_eq!(header.as_slice(), BALLAST_SENTINEL);
}
