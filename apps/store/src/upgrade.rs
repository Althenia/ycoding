pub(crate) mod artifact_removal;
mod coverage;
pub(crate) mod decimal;
mod diagnostics;
mod projections;

use crate::{
    Catalog, Error, Metadata, Options, TableDeclaration, TableSpec,
    analytics::facts,
    backup,
    budget::Budget,
    catalog::definition,
    digest::Digest,
    engine::index_storage_key,
    metadata::{commit_error, inspect},
    native::{self, DatabaseKind},
    resources::{
        KvTable, Request, RequestTable, UsageAnalyticsRequest, UsageAnalyticsRequestTable,
    },
    session::{Document, Job, JobTable, Session, SessionTable, Task, TaskTable, codec::Field},
};
use redb::{
    Database, DatabaseError, Durability, ReadOnlyDatabase, ReadTransaction, ReadableDatabase,
    ReadableTable, ReadableTableMetadata, WriteTransaction,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
    ops::Bound,
    path::Path,
    sync::OnceLock,
};
use ycoding_schema::{
    JsonValue, LosslessString, domain, model, permission, provider_request, session_event,
    session_message, session_origin, session_revert, session_scope, token_usage, tool_invocation,
    usage_anchor,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Predecessor {
    BeforeExternalInvocation,
    BeforeAnalytics,
    BeforeIncidents,
    BeforeMcpEvents,
    BeforeUsage,
    BeforeSessionOrigin,
    BeforeSessionScope,
    BeforeUsageDecimal,
    BeforeNonnegativeUsageCost,
    BeforeArtifactRemoval,
    BeforeUsageFacts,
    UsageFacts,
    ProviderQuota,
    ActiveTranscript,
    SessionDiagnostics,
    ReadProjections,
    WorkArchive,
    DurableProjections,
    DiagnosticWindows,
    PreparedSessions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Current,
    Upgraded(Predecessor),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetainedReason {
    VersionOrManifestMismatch,
    DatabaseIdentityMismatch,
    PrePruneBackupUnsealed,
    PathNotOwned,
    SymlinkOrNonRegularFile,
    OwnerMismatch,
    RemoveFailed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetainedArtifact {
    pub path: std::path::PathBuf,
    pub reason: RetainedReason,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RollbackCleanupReport {
    pub removed: Vec<std::path::PathBuf>,
    pub reclaimed_bytes: u64,
    pub retained: Vec<RetainedArtifact>,
    pub manifest_removed: bool,
}

pub fn rollback_manifest_path(database: &Path) -> std::path::PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(".upgrade-rollback-manifest");
    name.into()
}

const BEFORE_ANALYTICS: &str = "843dd129682457a44d2a4ed4cb82f6e701a4d5a202cb2fb8073a6e1bd52dc097";
const BEFORE_INCIDENTS: &str = "1f4a70c9d374ab7c72c2c008b215b0a2ffa311998c8642852d21a561293e01a4";
const BEFORE_MCP_EVENTS: &str = "eae73fc56ca9922bb834c6dc96fc72fafce5b2daf9c948f087edacdb727ae15b";
const BEFORE_USAGE: &str = "926944e936a761b1887f81c0974ca375837f6c702b13983f1948e1d4a5c4dd11";
const BEFORE_SESSION_ORIGIN: &str =
    "be6bbcc6f97dd0ee73b8f23456deb4bd24c1efff8f2f83d6f25d6b2970656f19";
const BEFORE_SESSION_SCOPE: &str =
    "74e3d3f1afae2aaf16095f15ba056fd9b0d28974d161f5734911318c34457045";
const BATCH: usize = 256;
const MANIFEST: &[u8] = b"catalog_manifest";
const FACTS: &str = "usage_analytics_request";
const ADDED_SINCE_USAGE: &[&str] = &[
    "usage_cell",
    "usage_cell_leaf",
    "usage_cell_sample",
    "usage_cell_unpriced",
    "usage_cell_backfill",
    "coordination_group",
    "coordination_member",
    "usage_fact",
    "usage_fact_backfill",
    "consumer_cursor",
    "workspace_view",
    "workspace_view_source",
    "provider_quota_snapshot",
    "provider_quota_sample",
];

type Convert = fn(&[u8]) -> Result<Vec<u8>, Error>;
type FreeBytes<'a> = &'a (dyn Fn(&Path) -> Result<u64, Error> + Sync);

pub fn core(
    path: &Path,
    options: Options,
    free_bytes: impl Fn(&Path) -> Result<u64, Error> + Sync,
) -> Result<Outcome, Error> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("ycoding-store-upgrade".to_owned())
            .spawn_scoped(scope, || upgrade(path, options, &free_bytes))?
            .join()
            .map_err(|_| Error::WriterPanicked)?
    })
}

fn upgrade(path: &Path, options: Options, free_bytes: FreeBytes<'_>) -> Result<Outcome, Error> {
    let budget = Budget::canonical(path)?;
    let mut builder = Database::builder();
    builder.set_cache_size(options.cache_bytes);
    match builder.open_read_only(path) {
        Ok(database) => {
            let outcome = upgrade_open(path, path, database, options, free_bytes, &budget)?;
            #[cfg(unix)]
            backup::reclaim_recovery_stages(path, &budget)?;
            Ok(outcome)
        }
        Err(DatabaseError::RepairAborted) => {
            #[cfg(unix)]
            backup::reclaim_recovery_stages(path, &budget)?;
            backup::recover(path, &budget, |staged| {
                drop(budget.open(staged, &builder)?);
                upgrade_open(
                    path,
                    staged,
                    builder.open_read_only(staged)?,
                    options,
                    free_bytes,
                    &budget,
                )
            })
        }
        Err(error) => Err(error.into()),
    }
}

fn upgrade_open(
    path: &Path,
    source: &Path,
    database: ReadOnlyDatabase,
    options: Options,
    free_bytes: FreeBytes<'_>,
    storage: &Budget,
) -> Result<Outcome, Error> {
    let target = native::catalog(DatabaseKind::Core);
    let read = database.begin_read()?;
    let manifest = stored_manifest(&read)?;
    let predecessor = Predecessor::identify(&manifest)?;
    let metadata = inspect(&read, predecessor.catalog()?)?;
    let mut budget = decimal::Budget::default();
    let decimals = if matches!(
        predecessor,
        Predecessor::ProviderQuota
            | Predecessor::ActiveTranscript
            | Predecessor::SessionDiagnostics
            | Predecessor::ReadProjections
            | Predecessor::WorkArchive
            | Predecessor::DurableProjections
            | Predecessor::DiagnosticWindows
            | Predecessor::PreparedSessions
    ) && decimal::current_layout(&read)?
    {
        None
    } else {
        decimal::prepare(&read, predecessor.catalog()?, &mut budget)?
    };
    let current = manifest == target.manifest() && decimals.is_none();
    if current {
        coverage::resume_seal(path, &metadata, storage)?;
    }
    let pruned = Pruned::inspect(path, &read, &metadata, current, &mut budget)?;
    let outcome = if matches!(
        predecessor,
        Predecessor::ProviderQuota
            | Predecessor::ActiveTranscript
            | Predecessor::SessionDiagnostics
            | Predecessor::ReadProjections
            | Predecessor::WorkArchive
            | Predecessor::DurableProjections
            | Predecessor::DiagnosticWindows
            | Predecessor::PreparedSessions
            | Predecessor::BeforeUsageFacts
    ) && (decimals.is_some()
        || (current
            && matches!(
                &pruned,
                Pruned::Predecessor {
                    predecessor: Predecessor::SessionDiagnostics
                        | Predecessor::ReadProjections
                        | Predecessor::WorkArchive
                        | Predecessor::DurableProjections
                        | Predecessor::DiagnosticWindows
                        | Predecessor::PreparedSessions,
                    decimals: Some(_)
                }
            ))) {
        Predecessor::BeforeNonnegativeUsageCost
    } else {
        predecessor
    };
    if matches!(&pruned, Pruned::UnsealedFirst) {
        backup::seal_first_backup(path, &read, target, &metadata, storage)?;
    }
    if current
        && matches!(
            &pruned,
            Pruned::Absent | Pruned::UnsealedFirst | Pruned::Upgraded { sealed: true }
        )
    {
        let plan = coverage::Plan::inspect(path, &read)?;
        if plan.empty() {
            return Ok(Outcome::Current);
        }
        plan.preserve(path, source, &read, &metadata, storage, free_bytes)?;
        drop(read);
        drop(database);
        plan.apply(path, source, &metadata, storage, options)?;
        return Ok(Outcome::Upgraded(predecessor));
    }
    storage.admit()?;
    let mut owned_backups = Vec::new();
    if !current {
        let primary_backup = predecessor.backup_path(path, target.version);
        let newly_owned = !primary_backup.try_exists()?;
        backup::preserve(
            &read,
            source,
            &primary_backup,
            predecessor.catalog()?,
            &metadata,
            free_bytes,
            storage,
        )?;
        if newly_owned {
            owned_backups.push(primary_backup);
        }
    }
    drop(read);
    drop(database);
    if let Some(pre_prune_backup) =
        pruned.upgrade(path, options, &metadata, free_bytes, storage, budget)?
    {
        owned_backups.push(pre_prune_backup);
    }
    if !current {
        migrate(
            &storage.open(
                source,
                Database::builder().set_cache_size(options.cache_bytes),
            )?,
            predecessor,
            decimals,
        )?;
    }
    if !owned_backups.is_empty()
        && let Err(error) = write_rollback_manifest(path, &target, &metadata, &owned_backups)
    {
        tracing::warn!(
            %error,
            "failed to persist committed upgrade rollback manifest; retaining rollback backups"
        );
    }
    Ok(Outcome::Upgraded(outcome))
}

fn prune_upgrade_copy(path: &Path, target_version: u64) -> Result<std::path::PathBuf, Error> {
    for version in (8..=target_version).rev() {
        let copy = backup::catalog_upgrade_path(path, version);
        if copy.try_exists()? {
            return Ok(copy);
        }
    }
    Ok(backup::upgrade_path(path))
}

// A writer can die while migrating the published pre-prune snapshot. Its own
// pre-upgrade copy was verified before that writer was opened. Prove either
// side of the atomic migration against that copy before publishing a repair.
fn repair_prune_migration(
    path: &Path,
    metadata: &Metadata,
    storage: &Budget,
    options: Options,
    budget: decimal::Budget,
) -> Result<(), Error> {
    #[cfg(unix)]
    backup::reclaim_recovery_stages(path, storage)?;
    let target = native::catalog(DatabaseKind::Core);
    let copy = prune_upgrade_copy(path, target.version)?;
    let original = backup::open_copy(&copy).map_err(|error| match error {
        Error::Io(ref source) if source.kind() == ErrorKind::NotFound => {
            Error::Rejected("interrupted backup migration has no pre-upgrade copy")
        }
        other => other,
    })?;
    let original = original.begin_read()?;
    let predecessor = Predecessor::identify(&stored_manifest(&original)?)?;
    let catalog = predecessor.catalog()?;
    if inspect(&original, catalog)? != *metadata {
        return Err(Error::Rejected("pre-upgrade copy identity mismatch"));
    }
    backup::recover(path, storage, |stage| {
        let mut db = storage.open(
            stage,
            Database::builder().set_cache_size(options.cache_bytes),
        )?;
        if !db.check_integrity()? {
            return Err(Error::Rejected("pre-prune backup integrity mismatch"));
        }
        let read = db.begin_read()?;
        let recovered = Predecessor::identify(&stored_manifest(&read)?)?;
        let recovered_catalog = recovered.catalog()?;
        if inspect(&read, recovered_catalog)? != *metadata {
            return Err(Error::Rejected("pre-prune backup identity mismatch"));
        }
        let mut available = budget;
        let plan = decimal::prepare(&read, recovered_catalog, &mut available)?;
        if recovered_catalog.version != target.version || plan.is_some() {
            if matches!(
                recovered,
                Predecessor::ActiveTranscript
                    | Predecessor::SessionDiagnostics
                    | Predecessor::ReadProjections
                    | Predecessor::WorkArchive
                    | Predecessor::DurableProjections
            ) && (recovered != predecessor
                || (plan.is_none()
                    && copy == backup::catalog_upgrade_path(path, recovered_catalog.version)))
            {
                if predecessor.backup_path(path, recovered_catalog.version) != copy {
                    return Err(mismatch());
                }
                migrated_rows(&original, &read, predecessor, recovered_catalog, available)?;
            } else if recovered == predecessor {
                backup::same_rows(&original, &read, catalog)?;
            } else {
                return Err(mismatch());
            }
            drop(read);
            migrate(&db, recovered, plan)?;
        }
        let read = db.begin_read()?;
        if inspect(&read, target)? != *metadata {
            return Err(Error::Rejected("pre-prune backup identity mismatch"));
        }
        migrated_rows(&original, &read, predecessor, target, budget)
    })
}

enum Pruned {
    Absent,
    UnsealedFirst,
    InterruptedMigration,
    Predecessor {
        predecessor: Predecessor,
        decimals: Option<decimal::Plan>,
    },
    Upgraded {
        sealed: bool,
    },
}

impl Pruned {
    fn inspect(
        database: &Path,
        source: &ReadTransaction,
        metadata: &Metadata,
        current: bool,
        budget: &mut decimal::Budget,
    ) -> Result<Self, Error> {
        let backup = backup::path(database);
        if !backup.try_exists()? {
            return Ok(Self::Absent);
        }
        let file = match backup::open_copy(&backup) {
            Err(Error::Storage(redb::Error::RepairAborted)) => {
                return Ok(Self::InterruptedMigration);
            }
            result => result?,
        };
        let sealed = backup::sealed(database, metadata)?;
        let read = file.begin_read()?;
        let manifest = stored_manifest(&read)?;
        let target = native::catalog(DatabaseKind::Core);
        let copy = prune_upgrade_copy(&backup, target.version)?;
        if current
            && sealed == Some(true)
            && manifest == target.manifest()
            && !copy.try_exists()?
            && decimal::current_layout(&read)?
        {
            if inspect(&read, target)? != *metadata {
                return Err(Error::Rejected("pre-prune backup identity mismatch"));
            }
            return Ok(Self::Upgraded { sealed: true });
        }
        let decimals = if manifest == target.manifest() {
            decimal::prepare(&read, target, budget)?
        } else {
            None
        };
        if manifest == target.manifest() && decimals.is_none() {
            if inspect(&read, target)? != *metadata {
                return Err(Error::Rejected("pre-prune backup identity mismatch"));
            }
            let original = match backup::open_copy(&copy) {
                Err(Error::Io(error)) if error.kind() == ErrorKind::NotFound => {
                    if sealed == Some(true) {
                        return Ok(Self::Upgraded { sealed: true });
                    }
                    if current && sealed.is_none() {
                        return Ok(Self::UnsealedFirst);
                    }
                    return Err(Error::Rejected(
                        "upgraded pre-prune backup has no pre-upgrade copy",
                    ));
                }
                result => result?,
            };
            let original = original.begin_read()?;
            let predecessor = Predecessor::identify(&stored_manifest(&original)?)?;
            if inspect(&original, predecessor.catalog()?)? != *metadata {
                return Err(Error::Rejected("pre-upgrade copy identity mismatch"));
            }
            migrated_rows(&original, &read, predecessor, target, *budget)?;
            return Ok(Self::Upgraded {
                sealed: sealed == Some(true),
            });
        }
        let predecessor = Predecessor::identify(&manifest)?;
        let decimals = match decimals {
            Some(plan) => Some(plan),
            None => decimal::prepare(&read, predecessor.catalog()?, budget)?,
        };
        let catalog = predecessor.catalog()?;
        if inspect(&read, catalog)? != *metadata {
            return Err(Error::Rejected("pre-prune backup identity mismatch"));
        }
        let intermediate = matches!(
            predecessor,
            Predecessor::ActiveTranscript
                | Predecessor::SessionDiagnostics
                | Predecessor::ReadProjections
                | Predecessor::WorkArchive
                | Predecessor::DurableProjections
                | Predecessor::DiagnosticWindows
        );
        let prior = if intermediate {
            prune_upgrade_copy(&backup, catalog.version)?
        } else {
            backup::catalog_upgrade_path(&backup, 8)
        };
        let has_prior = prior.try_exists()?;
        if intermediate && has_prior {
            let original = backup::open_copy(&prior)?.begin_read()?;
            let previous = Predecessor::identify(&stored_manifest(&original)?)?;
            let previous_catalog = previous.catalog()?;
            if previous.backup_path(&backup, catalog.version) != prior
                || inspect(&original, previous_catalog)? != *metadata
            {
                return Err(Error::Rejected("pre-upgrade copy identity mismatch"));
            }
            if previous == predecessor && decimals.is_some() && sealed == Some(true) {
                backup::same_rows(&original, &read, catalog)?;
            } else {
                migrated_rows(&original, &read, previous, catalog, *budget)?;
            }
        } else if sealed == Some(false) {
            return Err(Error::Rejected(
                "pre-prune backup completion marker mismatch",
            ));
        } else if sealed.is_none() {
            if inspect(source, catalog)? != *metadata {
                return Err(Error::Rejected("pre-prune backup identity mismatch"));
            }
            backup::same_rows(source, &read, catalog)?;
        }
        if catalog.version < 8 && has_prior {
            backup::proven(&read, &prior, catalog, metadata)?;
        }
        let copy = predecessor.backup_path(&backup, target.version);
        if copy.try_exists()? {
            backup::proven(&read, &copy, catalog, metadata)?;
        }
        Ok(Self::Predecessor {
            predecessor,
            decimals,
        })
    }

    fn upgrade(
        self,
        database: &Path,
        options: Options,
        metadata: &Metadata,
        free_bytes: FreeBytes<'_>,
        storage: &Budget,
        budget: decimal::Budget,
    ) -> Result<Option<std::path::PathBuf>, Error> {
        let backup = backup::path(database);
        match self {
            Self::Absent | Self::UnsealedFirst | Self::Upgraded { sealed: true } => Ok(None),
            Self::Upgraded { sealed: false } => {
                backup::reseal(
                    database,
                    native::catalog(DatabaseKind::Core),
                    metadata,
                    storage,
                )?;
                Ok(None)
            }
            Self::InterruptedMigration => {
                repair_prune_migration(&backup, metadata, storage, options, budget)?;
                backup::reseal(
                    database,
                    native::catalog(DatabaseKind::Core),
                    metadata,
                    storage,
                )?;
                Ok(None)
            }
            Self::Predecessor {
                predecessor,
                decimals,
            } => {
                let copy =
                    predecessor.backup_path(&backup, native::catalog(DatabaseKind::Core).version);
                let newly_owned = !copy.try_exists()?;
                {
                    let file = ReadOnlyDatabase::open(&backup)?;
                    backup::preserve(
                        &file.begin_read()?,
                        &backup,
                        &copy,
                        predecessor.catalog()?,
                        metadata,
                        free_bytes,
                        storage,
                    )?;
                }
                migrate(
                    &storage.open(
                        &backup,
                        Database::builder().set_cache_size(options.cache_bytes),
                    )?,
                    predecessor,
                    decimals,
                )?;
                backup::reseal(
                    database,
                    native::catalog(DatabaseKind::Core),
                    metadata,
                    storage,
                )?;
                Ok(newly_owned.then_some(copy))
            }
        }
    }
}

const MAX_ROLLBACK_MANIFEST_BYTES: u64 = 16 * 1024;
const MAX_ROLLBACK_ENTRIES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RollbackKind {
    Primary,
    PrePrune,
}

struct ParsedRollbackManifest {
    target_version: u64,
    target_manifest: [u8; 32],
    database_identity: [u8; 16],
    generation: u64,
    entries: Vec<(String, String)>,
}

fn rollback_identity(meta: &std::fs::Metadata) -> std::io::Result<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(format!(
            "{}:{}:{}:{}:{}",
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.ctime(),
            meta.ctime_nsec()
        ))
    }
    #[cfg(not(unix))]
    {
        Ok(format!(
            "{:?}:{:?}:{}",
            meta.created()?,
            meta.modified()?,
            meta.len()
        ))
    }
}

fn classify_rollback_filename(database: &Path, filename: &str) -> Option<RollbackKind> {
    if filename.is_empty()
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains("..")
    {
        return None;
    }
    let db_name = database.file_name()?.to_str()?;
    let rest = filename.strip_prefix(db_name)?;
    let check_upgrade_suffix = |suffix: &str| -> bool {
        let Some(middle) = suffix
            .strip_prefix(".pre-upgrade-v")
            .and_then(|value| value.strip_suffix("-backup"))
        else {
            return false;
        };
        !middle.is_empty()
            && middle.bytes().all(|byte| byte.is_ascii_digit())
            && middle.parse::<u64>().is_ok()
    };
    if check_upgrade_suffix(rest) {
        return Some(RollbackKind::Primary);
    }
    if let Some(pre_prune_rest) = rest.strip_prefix(".pre-prune-backup")
        && check_upgrade_suffix(pre_prune_rest)
    {
        return Some(RollbackKind::PrePrune);
    }
    None
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn sync_directory(directory: &Path) {
    #[cfg(unix)]
    if let Ok(file) = std::fs::File::open(directory) {
        let _ = file.sync_all();
    }
    #[cfg(not(unix))]
    let _ = directory;
}

fn parse_rollback_manifest(text: &str) -> Result<ParsedRollbackManifest, Error> {
    let mut schema = None;
    let mut owner = None;
    let mut state = None;
    let mut target_version = None;
    let mut target_manifest = None;
    let mut database_identity = None;
    let mut generation = None;
    let mut entries = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(Error::Rejected("invalid rollback manifest line"));
        };
        match key {
            "schema" => schema = Some(value),
            "owner" => owner = Some(value),
            "state" => state = Some(value),
            "target_version" => {
                target_version = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| Error::Rejected("invalid rollback manifest version"))?,
                );
            }
            "target_manifest" => {
                target_manifest = Some(
                    decode_hex::<32>(value)
                        .ok_or(Error::Rejected("invalid rollback manifest digest"))?,
                );
            }
            "database_identity" => {
                database_identity = Some(decode_hex::<16>(value).ok_or(Error::Rejected(
                    "invalid rollback manifest database identity",
                ))?);
            }
            "generation" => {
                generation = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| Error::Rejected("invalid rollback manifest generation"))?,
                );
            }
            "entry" => {
                if entries.len() >= MAX_ROLLBACK_ENTRIES {
                    return Err(Error::Rejected("rollback manifest exceeds entry limit"));
                }
                let (identity, name) = value.split_once('\t').unwrap_or(("", value));
                entries.push((name.to_owned(), identity.to_owned()));
            }
            _ => return Err(Error::Rejected("unknown rollback manifest field")),
        }
    }
    if schema != Some("1")
        || owner != Some("ycoding-store-upgrade")
        || state != Some("committed")
        || entries.is_empty()
    {
        return Err(Error::Rejected("uncommitted or invalid rollback manifest"));
    }
    Ok(ParsedRollbackManifest {
        target_version: target_version
            .ok_or(Error::Rejected("missing rollback manifest version"))?,
        target_manifest: target_manifest
            .ok_or(Error::Rejected("missing rollback manifest digest"))?,
        database_identity: database_identity.ok_or(Error::Rejected(
            "missing rollback manifest database identity",
        ))?,
        generation: generation.ok_or(Error::Rejected("missing rollback manifest generation"))?,
        entries,
    })
}

fn write_rollback_manifest(
    database: &Path,
    target: &Catalog,
    metadata: &Metadata,
    owned_backups: &[std::path::PathBuf],
) -> Result<(), Error> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let manifest_path = rollback_manifest_path(database);
    let parent = database
        .parent()
        .ok_or(Error::Rejected("database has no parent directory"))?;
    let mut names = BTreeMap::new();
    if let Ok(meta) = std::fs::symlink_metadata(&manifest_path) {
        if !meta.is_file() || meta.len() > MAX_ROLLBACK_MANIFEST_BYTES {
            return Err(Error::Rejected("untrusted rollback manifest"));
        }
        let existing = parse_rollback_manifest(&std::fs::read_to_string(&manifest_path)?)?;
        if existing.database_identity != metadata.database_identity
            || existing.generation != metadata.generation
        {
            return Err(Error::Rejected("rollback manifest has another owner"));
        }
        for (name, identity) in existing.entries {
            if classify_rollback_filename(database, &name).is_some()
                && !identity.is_empty()
                && let Ok(meta) = std::fs::symlink_metadata(parent.join(&name))
                && meta.is_file()
                && rollback_identity(&meta)? == identity
            {
                names.insert(name, identity);
            }
        }
    }
    for backup_path in owned_backups {
        let Some(name) = backup_path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        let meta = std::fs::symlink_metadata(backup_path)?;
        if classify_rollback_filename(database, name).is_some()
            && meta.is_file()
            && !name.contains(['\n', '\r', '\t'])
        {
            names.insert(name.to_owned(), rollback_identity(&meta)?);
        }
    }
    if names.is_empty() {
        return Ok(());
    }
    let mut contents = String::new();
    contents.push_str("schema=1\n");
    contents.push_str("owner=ycoding-store-upgrade\n");
    contents.push_str("state=committed\n");
    contents.push_str(&format!("target_version={}\n", target.version));
    contents.push_str(&format!(
        "target_manifest={}\n",
        encode_hex(&Digest::of(&target.manifest()))
    ));
    contents.push_str(&format!(
        "database_identity={}\n",
        encode_hex(&metadata.database_identity)
    ));
    contents.push_str(&format!("generation={}\n", metadata.generation));
    for (name, identity) in names.into_iter().take(MAX_ROLLBACK_ENTRIES) {
        contents.push_str(&format!("entry={identity}\t{name}\n"));
    }

    let mut temp_name = manifest_path.as_os_str().to_owned();
    temp_name.push(format!(
        ".tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let temp = std::path::PathBuf::from(temp_name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write_result = (|| -> std::io::Result<()> {
        let mut file = options.open(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, &manifest_path)?;
        sync_directory(parent);
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    write_result.map_err(Error::Io)
}

pub fn cleanup_verified_rollback(
    database: &Path,
    active_metadata: &Metadata,
) -> Result<RollbackCleanupReport, Error> {
    let manifest_path = rollback_manifest_path(database);
    let manifest_meta = match std::fs::symlink_metadata(&manifest_path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(RollbackCleanupReport::default());
        }
        Err(error) => return Err(Error::Io(error)),
    };
    let parent = database
        .parent()
        .ok_or(Error::Rejected("database has no parent directory"))?;
    let parent_meta = std::fs::symlink_metadata(parent)?;
    let db_meta = std::fs::symlink_metadata(database)?;
    if !parent_meta.file_type().is_dir()
        || !db_meta.file_type().is_file()
        || !manifest_meta.file_type().is_file()
        || manifest_meta.len() > MAX_ROLLBACK_MANIFEST_BYTES
    {
        return Err(Error::Rejected("untrusted rollback manifest or directory"));
    }
    #[cfg(unix)]
    let expected_uid = {
        use std::os::unix::fs::MetadataExt;
        let uid = db_meta.uid();
        if parent_meta.uid() != uid || manifest_meta.uid() != uid {
            return Err(Error::Rejected("rollback manifest owner mismatch"));
        }
        uid
    };

    let raw = std::fs::read_to_string(&manifest_path)?;
    let parsed = parse_rollback_manifest(&raw)?;
    let target = native::catalog(DatabaseKind::Core);

    let mut report = RollbackCleanupReport::default();
    if parsed.target_version != target.version
        || parsed.target_manifest != Digest::of(&target.manifest())
    {
        for (entry, _) in parsed.entries {
            report.retained.push(RetainedArtifact {
                path: parent.join(entry),
                reason: RetainedReason::VersionOrManifestMismatch,
            });
        }
        return Ok(report);
    }
    if parsed.database_identity != active_metadata.database_identity
        || parsed.generation != active_metadata.generation
    {
        for (entry, _) in parsed.entries {
            report.retained.push(RetainedArtifact {
                path: parent.join(entry),
                reason: RetainedReason::DatabaseIdentityMismatch,
            });
        }
        return Ok(report);
    }

    let pre_prune_sealed = std::fs::symlink_metadata(backup::path(database))
        .is_ok_and(|meta| meta.is_file())
        && std::fs::symlink_metadata(backup::marker(database)).is_ok_and(|meta| meta.is_file())
        && backup::sealed(database, active_metadata)? == Some(true);
    for (entry, identity) in parsed.entries {
        let candidate = parent.join(&entry);
        let Some(kind) = classify_rollback_filename(database, &entry) else {
            report.retained.push(RetainedArtifact {
                path: candidate,
                reason: RetainedReason::PathNotOwned,
            });
            continue;
        };
        if kind == RollbackKind::PrePrune && !pre_prune_sealed {
            report.retained.push(RetainedArtifact {
                path: candidate,
                reason: RetainedReason::PrePruneBackupUnsealed,
            });
            continue;
        }
        let meta = match std::fs::symlink_metadata(&candidate) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                report.retained.push(RetainedArtifact {
                    path: candidate,
                    reason: RetainedReason::RemoveFailed(error.to_string()),
                });
                continue;
            }
        };
        if !meta.file_type().is_file() {
            report.retained.push(RetainedArtifact {
                path: candidate,
                reason: RetainedReason::SymlinkOrNonRegularFile,
            });
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != expected_uid {
                report.retained.push(RetainedArtifact {
                    path: candidate,
                    reason: RetainedReason::OwnerMismatch,
                });
                continue;
            }
        }
        if identity.is_empty() || rollback_identity(&meta)? != identity {
            report.retained.push(RetainedArtifact {
                path: candidate,
                reason: RetainedReason::PathNotOwned,
            });
            continue;
        }
        let size = meta.len();
        match std::fs::remove_file(&candidate) {
            Ok(()) => {
                report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(size);
                report.removed.push(candidate);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                report.retained.push(RetainedArtifact {
                    path: candidate,
                    reason: RetainedReason::RemoveFailed(error.to_string()),
                });
            }
        }
    }

    if !report.removed.is_empty() {
        sync_directory(parent);
    }

    if report.retained.is_empty() {
        match std::fs::remove_file(&manifest_path) {
            Ok(()) => {
                sync_directory(parent);
                report.manifest_removed = true;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                report.manifest_removed = true;
            }
            Err(error) => {
                report.retained.push(RetainedArtifact {
                    path: manifest_path,
                    reason: RetainedReason::RemoveFailed(error.to_string()),
                });
            }
        }
    }

    Ok(report)
}

impl Predecessor {
    fn backup_path(self, database: &Path, target_version: u64) -> std::path::PathBuf {
        match self {
            Self::BeforeUsageFacts
            | Self::UsageFacts
            | Self::ProviderQuota
            | Self::ActiveTranscript
            | Self::SessionDiagnostics
            | Self::ReadProjections
            | Self::WorkArchive
            | Self::DurableProjections
            | Self::DiagnosticWindows
            | Self::PreparedSessions => backup::catalog_upgrade_path(database, target_version),
            Self::BeforeAnalytics
            | Self::BeforeIncidents
            | Self::BeforeMcpEvents
            | Self::BeforeUsage
            | Self::BeforeSessionOrigin
            | Self::BeforeSessionScope
            | Self::BeforeUsageDecimal
            | Self::BeforeNonnegativeUsageCost
            | Self::BeforeArtifactRemoval
            | Self::BeforeExternalInvocation => backup::upgrade_path(database),
        }
    }

    fn identify(manifest: &[u8]) -> Result<Self, Error> {
        Self::pinned(manifest).ok_or(Error::Incompatible("unknown store catalog"))
    }

    fn pinned(manifest: &[u8]) -> Option<Self> {
        let target = native::catalog(DatabaseKind::Core);
        if manifest == target.manifest() {
            return Some(Self::PreparedSessions);
        }
        if manifest == Catalog::new(13, diagnostic_window_tables()).manifest() {
            return Some(Self::DiagnosticWindows);
        }
        if manifest == Catalog::new(12, durable_projection_tables()).manifest() {
            return Some(Self::DurableProjections);
        }
        if manifest == Catalog::new(11, work_archive_tables()).manifest() {
            return Some(Self::WorkArchive);
        }
        if manifest == Catalog::new(10, read_projections_tables()).manifest() {
            return Some(Self::ReadProjections);
        }
        if manifest == Catalog::new(9, session_diagnostics_tables()).manifest() {
            return Some(Self::SessionDiagnostics);
        }
        if manifest == Catalog::new(8, active_transcript_tables()).manifest() {
            return Some(Self::ActiveTranscript);
        }
        if manifest == Catalog::new(7, provider_quota_tables()).manifest() {
            return Some(Self::ProviderQuota);
        }
        if manifest == Catalog::new(6, before_provider_quota_tables()).manifest() {
            return Some(Self::UsageFacts);
        }
        if manifest == Catalog::new(6, before_external_invocation_tables()).manifest() {
            return Some(Self::BeforeExternalInvocation);
        }
        if manifest == Catalog::new(5, legacy_analytics_tables()).manifest() {
            return Some(Self::BeforeUsageFacts);
        }
        if manifest == Catalog::new(4, with_artifacts()).manifest() {
            return Some(Self::BeforeUsageDecimal);
        }
        if manifest == Catalog::new(5, with_artifacts()).manifest() {
            return Some(Self::BeforeArtifactRemoval);
        }
        let mut digest = Digest::new();
        digest.update(manifest);
        match digest.finish().as_str() {
            BEFORE_ANALYTICS => Some(Self::BeforeAnalytics),
            BEFORE_INCIDENTS => Some(Self::BeforeIncidents),
            BEFORE_MCP_EVENTS => Some(Self::BeforeMcpEvents),
            BEFORE_USAGE => Some(Self::BeforeUsage),
            BEFORE_SESSION_ORIGIN => Some(Self::BeforeSessionOrigin),
            BEFORE_SESSION_SCOPE => Some(Self::BeforeSessionScope),
            _ => None,
        }
    }

    fn catalog(self) -> Result<Catalog, Error> {
        static BEFORE_ANALYTICS_TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
        static BEFORE_INCIDENTS_TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
        static BEFORE_MCP_EVENTS_TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
        static BEFORE_USAGE_TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
        static BEFORE_SESSION_ORIGIN_TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
        static BEFORE_SESSION_SCOPE_TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
        static BEFORE_USAGE_DECIMAL_TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
        static BEFORE_NONNEGATIVE_USAGE_COST_TABLES: OnceLock<Vec<TableDeclaration>> =
            OnceLock::new();
        static BEFORE_ARTIFACT_REMOVAL_TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
        const MCP_EVENTS: &[&str] = &["mcp_event_subscription", "mcp_event_outbox"];
        const INCIDENTS: &[&str] = &[
            "model_incident",
            "model_guidance_clear",
            "mcp_event_subscription",
            "mcp_event_outbox",
        ];
        const ANALYTICS: &[&str] = &[
            "model_incident",
            "model_guidance_clear",
            "usage_analytics_request",
            "mcp_event_subscription",
            "mcp_event_outbox",
        ];
        let (tables, removed, version) = match self {
            Self::UsageFacts => {
                return Ok(Catalog::new(6, before_provider_quota_tables()));
            }
            Self::BeforeExternalInvocation => {
                return Ok(Catalog::new(6, before_external_invocation_tables()));
            }
            Self::BeforeAnalytics => (&BEFORE_ANALYTICS_TABLES, ANALYTICS, 1),
            Self::BeforeIncidents => (&BEFORE_INCIDENTS_TABLES, INCIDENTS, 1),
            Self::BeforeMcpEvents => (&BEFORE_MCP_EVENTS_TABLES, MCP_EVENTS, 1),
            Self::BeforeUsage => (&BEFORE_USAGE_TABLES, &[] as &[&str], 1),
            Self::BeforeSessionOrigin => (&BEFORE_SESSION_ORIGIN_TABLES, &[] as &[&str], 2),
            Self::BeforeSessionScope => (&BEFORE_SESSION_SCOPE_TABLES, &[] as &[&str], 3),
            Self::BeforeUsageDecimal => (&BEFORE_USAGE_DECIMAL_TABLES, &[] as &[&str], 4),
            Self::BeforeUsageFacts | Self::BeforeNonnegativeUsageCost => {
                (&BEFORE_NONNEGATIVE_USAGE_COST_TABLES, &[] as &[&str], 5)
            }
            Self::BeforeArtifactRemoval => (&BEFORE_ARTIFACT_REMOVAL_TABLES, &[] as &[&str], 5),
            Self::ProviderQuota => return Ok(Catalog::new(7, provider_quota_tables())),
            Self::ActiveTranscript => return Ok(Catalog::new(8, active_transcript_tables())),
            Self::SessionDiagnostics => return Ok(Catalog::new(9, session_diagnostics_tables())),
            Self::ReadProjections => return Ok(Catalog::new(10, read_projections_tables())),
            Self::WorkArchive => return Ok(Catalog::new(11, work_archive_tables())),
            Self::DurableProjections => return Ok(Catalog::new(12, durable_projection_tables())),
            Self::DiagnosticWindows => return Ok(Catalog::new(13, diagnostic_window_tables())),
            Self::PreparedSessions => return Ok(native::catalog(DatabaseKind::Core)),
        };
        let artifacts = !matches!(
            self,
            Self::BeforeNonnegativeUsageCost | Self::BeforeUsageFacts
        );
        let catalog = Catalog::new(
            version,
            tables.get_or_init(|| {
                legacy_analytics_tables()
                    .iter()
                    .copied()
                    .chain(
                        if artifacts {
                            artifact_removal::TABLES
                        } else {
                            &[]
                        }
                        .iter()
                        .copied(),
                    )
                    .filter(|table| {
                        !removed.contains(&table.name)
                            && (version >= 2 || !ADDED_SINCE_USAGE.contains(&table.name))
                    })
                    .collect()
            }),
        );
        let expected = if self == Self::BeforeNonnegativeUsageCost {
            Self::BeforeUsageFacts
        } else {
            self
        };
        if Self::pinned(&catalog.manifest()) != Some(expected) {
            return Err(Error::Incompatible(
                "predecessor catalog no longer matches its pinned manifest",
            ));
        }
        Ok(catalog)
    }

    fn converter(self, table: &str) -> Option<Convert> {
        match self {
            Self::PreparedSessions
            | Self::DiagnosticWindows
            | Self::DurableProjections
            | Self::WorkArchive
            | Self::ReadProjections
            | Self::SessionDiagnostics
            | Self::ActiveTranscript
            | Self::ProviderQuota
            | Self::UsageFacts => None,
            Self::BeforeExternalInvocation
            | Self::BeforeUsageFacts
            | Self::BeforeArtifactRemoval
            | Self::BeforeNonnegativeUsageCost
            | Self::BeforeUsageDecimal => match table {
                "session_task" => Some(task),
                _ => None,
            },
            Self::BeforeSessionScope => match table {
                "session_task" => Some(task),
                "session" => Some(session_without_scope),
                _ => None,
            },
            Self::BeforeSessionOrigin
            | Self::BeforeUsage
            | Self::BeforeMcpEvents
            | Self::BeforeIncidents => match table {
                "session_task" => Some(task),
                "session" => Some(session_without_origin),
                _ => None,
            },
            Self::BeforeAnalytics => match table {
                "session_task" => Some(task_without_usage),
                "session" => Some(session),
                "session_compaction_job" => Some(job),
                "session_provider_request" => Some(request),
                _ => None,
            },
        }
    }

    fn backfills_origins(self) -> bool {
        match self {
            Self::BeforeAnalytics
            | Self::BeforeIncidents
            | Self::BeforeMcpEvents
            | Self::BeforeUsage
            | Self::BeforeSessionOrigin => true,
            Self::BeforeSessionScope
            | Self::BeforeUsageDecimal
            | Self::BeforeNonnegativeUsageCost
            | Self::BeforeArtifactRemoval
            | Self::BeforeUsageFacts
            | Self::BeforeExternalInvocation
            | Self::UsageFacts
            | Self::ProviderQuota
            | Self::ActiveTranscript
            | Self::SessionDiagnostics
            | Self::ReadProjections
            | Self::WorkArchive
            | Self::DurableProjections
            | Self::DiagnosticWindows
            | Self::PreparedSessions => false,
        }
    }
}

pub fn before_read_projections(mut table: TableDeclaration) -> TableDeclaration {
    if let Some((last, prior)) = table.indexes.split_last()
        && matches!(
            (table.name, last.name),
            ("session_message", "session_message_captured_idx")
                | ("credential", "credential_integration_created_idx")
        )
    {
        table.indexes = prior;
    }
    table
}

fn diagnostic_window_tables() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        native::catalog(DatabaseKind::Core)
            .tables()
            .iter()
            .copied()
            .filter(|table| !crate::session::prepared::TABLES.contains(table))
            .collect()
    })
}

fn durable_projection_tables() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        diagnostic_window_tables()
            .iter()
            .copied()
            .filter(|table| !crate::session::diagnostics::TABLES.contains(table))
            .collect()
    })
}

fn work_archive_tables() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        durable_projection_tables()
            .iter()
            .copied()
            .filter(|table| !projections::V12_ADDED.contains(&table.name))
            .collect()
    })
}

fn read_projections_tables() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        work_archive_tables()
            .iter()
            .copied()
            .filter(|table| table.name != crate::coordination::WorkArchiveTable::NAME)
            .collect()
    })
}

fn session_diagnostics_tables() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        read_projections_tables()
            .iter()
            .copied()
            .filter(|table| !projections::V10_TABLES.contains(&table.name))
            .map(before_read_projections)
            .collect()
    })
}

fn active_transcript_tables() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        session_diagnostics_tables()
            .iter()
            .copied()
            .filter(|table| !crate::session::DIAGNOSTIC_TABLES.contains(table))
            .collect()
    })
}

fn provider_quota_tables() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        active_transcript_tables()
            .iter()
            .copied()
            .filter(|table| !crate::session::TRANSCRIPT_TABLES.contains(table))
            .collect()
    })
}

fn before_provider_quota_tables() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        provider_quota_tables()
            .iter()
            .copied()
            .filter(|table| {
                !matches!(
                    table.name,
                    "provider_quota_snapshot" | "provider_quota_sample"
                )
            })
            .collect()
    })
}

fn before_external_invocation_tables() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        before_provider_quota_tables()
            .iter()
            .copied()
            .filter(|table| table.name != "external_invocation")
            .collect()
    })
}

fn with_artifacts() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        legacy_analytics_tables()
            .iter()
            .chain(artifact_removal::TABLES)
            .copied()
            .collect()
    })
}

fn legacy_analytics_tables() -> &'static [TableDeclaration] {
    static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    TABLES.get_or_init(|| {
        provider_quota_tables()
            .iter()
            .copied()
            .filter(|table| {
                ![
                    facts::FactTable::NAME,
                    facts::BackfillTable::NAME,
                    facts::CursorTable::NAME,
                    crate::workspace_view::ViewTable::NAME,
                    crate::workspace_view::SourceTable::NAME,
                    "external_invocation",
                    crate::session::AdmissionReceiptTable::NAME,
                    crate::session::AttachmentRetirementTable::NAME,
                    "provider_quota_snapshot",
                    "provider_quota_sample",
                ]
                .contains(&table.name)
            })
            .collect()
    })
}

fn migrate(
    database: &Database,
    predecessor: Predecessor,
    decimals: Option<decimal::Plan>,
) -> Result<(), Error> {
    let catalog = predecessor.catalog()?;
    let previous = catalog.names();
    let target = native::catalog(DatabaseKind::Core);
    let mut write = database.begin_write()?;
    write.set_durability(Durability::Immediate)?;
    write.set_quick_repair(true);
    for name in target.names() {
        if !previous.contains(&name) {
            drop(write.open_table(definition(name))?);
        }
    }
    for name in &previous {
        if let Some(convert) = predecessor.converter(name) {
            rewrite(&write, name, convert)?;
        }
    }
    artifact_removal::apply(&write, catalog)?;
    if predecessor.backfills_origins() {
        backfill_origins(&write)?;
    }
    if !previous.contains(FACTS) {
        backfill(&write)?;
    }
    if let Some(decimals) = decimals {
        decimals.apply(&write)?;
    }
    if !previous.contains(crate::session::DiagnosticMessageTable::NAME) {
        diagnostics::backfill(&write)?;
        diagnostics::verify(|name| write.open_table(definition(name)))?;
    }
    if !previous.contains(crate::session::collection::PageTable::NAME) {
        projections::backfill_v10_indexes(&write)?;
        projections::verify_v10_indexes(|name| write.open_table(definition(name)))?;
    }
    if !previous.contains(crate::session::collection::OverflowTable::NAME) {
        projections::backfill_v12(&write)?;
        projections::verify_v12(|name| write.open_table(definition(name)))?;
    }
    if !previous.contains(crate::session::diagnostics::HistoryTable::NAME) {
        diagnostics::backfill_windows(&write)?;
        diagnostics::verify_windows(|name| write.open_table(definition(name)))?;
    }
    if !previous.contains(crate::session::prepared::WinnerTable::NAME) {
        diagnostics::backfill_prepared(&write)?;
        diagnostics::verify_prepared(|name| write.open_table(definition(name)))?;
    }
    if !previous.contains(facts::BackfillTable::NAME) {
        write
            .open_table(definition(facts::BackfillTable::NAME))?
            .insert(
                [].as_slice(),
                facts::BackfillTable::encode(&facts::Backfill::default())?.as_slice(),
            )?;
    }
    if !previous.contains(crate::session::TranscriptRebuildTable::NAME) {
        use crate::session::{TranscriptRebuild, TranscriptRebuildTable};
        let rebuild = TranscriptRebuild {
            message_after: None,
            session_after: None,
            messages_done: 0,
        };
        write
            .open_table(definition(TranscriptRebuildTable::NAME))?
            .insert(
                [].as_slice(),
                TranscriptRebuildTable::encode(&rebuild)?.as_slice(),
            )?;
    }
    {
        let mut metadata = write.open_table(definition("storage_metadata"))?;
        metadata.insert(MANIFEST, target.manifest().as_slice())?;
        metadata.insert(
            b"catalog_version".as_slice(),
            target.version.to_be_bytes().as_slice(),
        )?;
    }
    write.commit().map_err(commit_error)
}

fn rewrite(write: &WriteTransaction, name: &'static str, convert: Convert) -> Result<(), Error> {
    let mut table = write.open_table(definition(name))?;
    let mut after: Option<Vec<u8>> = None;
    loop {
        let batch = table
            .range((
                after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
            ))?
            .take(BATCH)
            .map(|entry| {
                let (key, value) = entry?;
                Ok((key.value().to_vec(), value.value().to_vec()))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        for (key, value) in &batch {
            table.insert(key.as_slice(), convert(value)?.as_slice())?;
        }
        if batch.len() < BATCH {
            return Ok(());
        }
        after = batch.last().map(|(key, _)| key.clone());
    }
}

fn backfill_origins(write: &WriteTransaction) -> Result<(), Error> {
    let mapped = executors(&write.open_table(definition(KvTable::NAME))?)?;
    let mut sessions = write.open_table(definition(SessionTable::NAME))?;
    for id in mapped.keys() {
        let key = key(id);
        let Some(value) = sessions
            .get(key.as_slice())?
            .map(|value| value.value().to_vec())
        else {
            continue;
        };
        let updated = tagged(&value, &mapped)?;
        if updated != value {
            sessions.insert(key.as_slice(), updated.as_slice())?;
        }
    }
    Ok(())
}

fn executors(
    kv: &impl ReadableTable<&'static [u8], &'static [u8]>,
) -> Result<BTreeMap<LosslessString, session_origin::Origin>, Error> {
    let mut mapped = BTreeMap::new();
    for entry in kv.iter()? {
        let (_, value) = entry?;
        let row = KvTable::decode(value.value())?;
        let Some(origin) = mapped_origin(&row.key) else {
            continue;
        };
        if let JsonValue::Object(object) = row.value.value()
            && let Some(JsonValue::String(id)) = object.get(&"sessionID".into())
        {
            mapped.insert(id.clone(), origin);
        }
    }
    Ok(mapped)
}

fn mapped_origin(key: &LosslessString) -> Option<session_origin::Origin> {
    let units = key.code_units().collect::<Vec<_>>();
    let tail = |prefix: &str| {
        let prefix = prefix.encode_utf16().collect::<Vec<_>>();
        units.strip_prefix(prefix.as_slice())
    };
    let dot = u16::from(b'.');
    if let Some(rest) = tail("dots.cca.thread.") {
        return (rest.first() != Some(&dot) && rest.contains(&dot) && units.last() != Some(&dot))
            .then_some(session_origin::Origin::DotsExecutor);
    }
    tail("dots.cca.unattributed.")
        .is_some_and(|rest| !rest.is_empty())
        .then_some(session_origin::Origin::DotsUnattributed)
}

fn tagged(
    value: &[u8],
    mapped: &BTreeMap<LosslessString, session_origin::Origin>,
) -> Result<Vec<u8>, Error> {
    let mut row = SessionTable::decode(value)?;
    if row.origin.is_none()
        && let Some(origin) = mapped.get(&row.id)
    {
        row.origin = Some(origin.as_str().into());
        return SessionTable::encode(&row);
    }
    Ok(value.to_vec())
}

fn backfill(write: &WriteTransaction) -> Result<(), Error> {
    let requests = write.open_table(definition(RequestTable::NAME))?;
    let sessions = write.open_table(definition(SessionTable::NAME))?;
    let tasks = write.open_table(definition(TaskTable::NAME))?;
    let mut facts = write.open_table(definition(FACTS))?;
    let index = &UsageAnalyticsRequestTable::INDEXES[0];
    let mut entries = write.open_table(definition(index.name))?;
    let mut after: Option<Vec<u8>> = None;
    loop {
        let batch = requests
            .range((
                after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
            ))?
            .take(BATCH)
            .map(|entry| {
                let (key, value) = entry?;
                Ok((key.value().to_vec(), value.value().to_vec()))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        for (key, value) in &batch {
            let Some(fact) = derive(&RequestTable::decode(value)?, &sessions, &tasks, false)?
            else {
                continue;
            };
            let primary = UsageAnalyticsRequestTable::primary_key(&fact);
            if primary != *key {
                return Err(Error::Incompatible(
                    "usage fact identity differs from its request",
                ));
            }
            if facts.get(primary.as_slice())?.is_some() {
                continue;
            }
            let logical = UsageAnalyticsRequestTable::index_key(index, &fact)?
                .ok_or(Error::Incompatible("usage fact has no time index key"))?;
            facts.insert(
                primary.as_slice(),
                UsageAnalyticsRequestTable::encode(&fact)?.as_slice(),
            )?;
            entries.insert(
                index_storage_key(index, &logical, &primary).as_slice(),
                primary.as_slice(),
            )?;
        }
        if batch.len() < BATCH {
            return Ok(());
        }
        after = batch.last().map(|(key, _)| key.clone());
    }
}

fn derive(
    request: &Request,
    sessions: &impl ReadableTable<&'static [u8], &'static [u8]>,
    tasks: &impl ReadableTable<&'static [u8], &'static [u8]>,
    frozen: bool,
) -> Result<Option<UsageAnalyticsRequest>, Error> {
    let lookup = |id: &LosslessString| -> Result<Option<Session>, Error> {
        let Some(value) = sessions.get(key(id).as_slice())? else {
            return Ok(None);
        };
        let value = if frozen {
            session(value.value())?
        } else {
            value.value().to_vec()
        };
        SessionTable::decode(&value).map(Some)
    };
    let Some(owner) = lookup(&request.session_id)? else {
        return Ok(None);
    };
    let mut path = Vec::new();
    let mut seen = BTreeSet::new();
    let mut current = Some(request.session_id.clone());
    while let Some(id) = current {
        if !seen.insert(id.clone()) {
            return Err(Error::Domain {
                kind: "usage_task_path",
                message: "Session ancestry contains a cycle",
            });
        }
        let Some(row) = lookup(&id)? else {
            break;
        };
        if tasks.get(key(&id).as_slice())?.is_some() {
            path.push(id);
        }
        current = row.parent_id;
    }
    Ok(Some(UsageAnalyticsRequest {
        id: request.id.clone(),
        session_id: request.session_id.clone(),
        project_id: owner.project_id,
        directory: owner.directory,
        workspace_id: owner.workspace_id,
        session_updated: owner.time_updated,
        agent: request.agent.clone(),
        source: request.source.clone(),
        model: request.model.clone(),
        usage_anchor: None,
        task_path: Document::from_domain(&path)?,
        request: request.request,
        attempts: request.attempts,
        continuation: request.continuation.clone(),
        invalidation: request.invalidation.clone(),
        prompt_cache_key: LosslessString::from_utf16(
            request.prompt_cache_key.code_units().take(8).collect(),
        ),
        usage_reported: request.usage_reported,
        cache_read_reported: request.cache_read_reported,
        cache_write_reported: request.cache_write_reported,
        tokens: request.tokens.clone(),
        cost: request.cost,
        timing: request.timing.clone(),
        time_created: request.time_created,
        outcome: request.outcome.clone(),
    }))
}

fn key(id: &LosslessString) -> Vec<u8> {
    crate::tuple_key(&[crate::KeyPart::String(id)])
}

fn backfilled_rows(original: &ReadTransaction, upgraded: &ReadTransaction) -> Result<(), Error> {
    let requests = original.open_table(definition(RequestTable::NAME))?;
    let sessions = original.open_table(definition(SessionTable::NAME))?;
    let tasks = original.open_table(definition(TaskTable::NAME))?;
    let facts = upgraded.open_table(definition(FACTS))?;
    let index = &UsageAnalyticsRequestTable::INDEXES[0];
    let entries = upgraded.open_table(definition(index.name))?;
    let mut stored = facts.iter()?;
    let mut count = 0u64;
    for entry in requests.iter()? {
        let (_, value) = entry?;
        let Some(fact) = derive(
            &RequestTable::decode(&request(value.value())?)?,
            &sessions,
            &tasks,
            true,
        )?
        else {
            continue;
        };
        let primary = UsageAnalyticsRequestTable::primary_key(&fact);
        let logical = UsageAnalyticsRequestTable::index_key(index, &fact)?
            .ok_or(Error::Incompatible("usage fact has no time index key"))?;
        let Some((stored_key, stored_value)) = stored.next().transpose()? else {
            return Err(mismatch());
        };
        if stored_key.value() != primary.as_slice()
            || stored_value.value() != UsageAnalyticsRequestTable::encode(&fact)?.as_slice()
            || entries
                .get(index_storage_key(index, &logical, &primary).as_slice())?
                .is_none_or(|value| value.value() != primary.as_slice())
        {
            return Err(mismatch());
        }
        count += 1;
    }
    if stored.next().is_some() || entries.len()? != count {
        return Err(mismatch());
    }
    Ok(())
}

fn migrated_rows(
    original: &ReadTransaction,
    upgraded: &ReadTransaction,
    predecessor: Predecessor,
    target: Catalog,
    budget: decimal::Budget,
) -> Result<(), Error> {
    let catalog = predecessor.catalog()?;
    let transformed = decimal::verify_transform(original, upgraded, catalog, budget)?;
    if catalog.version > target.version || (catalog.version == target.version && !transformed) {
        return Err(mismatch());
    }
    let previous = catalog.names();
    let mapped = executors(&original.open_table(definition(KvTable::NAME))?)?;
    let scrub = artifact_removal::Expected::new(original, catalog)?;
    scrub.removed(upgraded, catalog)?;
    let names = target.names();
    let derived = names.contains(crate::session::DiagnosticMessageTable::NAME)
        && !previous.contains(crate::session::DiagnosticMessageTable::NAME);
    if derived {
        diagnostics::verify(|name| upgraded.open_table(definition(name)))?;
    }
    let v10_indexes =
        names.contains(projections::CAPTURED) && !previous.contains(projections::CAPTURED);
    if v10_indexes {
        projections::verify_v10_indexes(|name| upgraded.open_table(definition(name)))?;
    }
    let v12_projections = names.contains(crate::session::collection::OverflowTable::NAME)
        && !previous.contains(crate::session::collection::OverflowTable::NAME);
    if v12_projections {
        projections::verify_v12(|name| upgraded.open_table(definition(name)))?;
    }
    let windows = names.contains(crate::session::diagnostics::HistoryTable::NAME)
        && !previous.contains(crate::session::diagnostics::HistoryTable::NAME);
    if windows {
        diagnostics::verify_windows(|name| upgraded.open_table(definition(name)))?;
    }
    let prepared = names.contains(crate::session::prepared::WinnerTable::NAME)
        && !previous.contains(crate::session::prepared::WinnerTable::NAME);
    if prepared {
        diagnostics::verify_prepared(|name| upgraded.open_table(definition(name)))?;
    }
    let v10_only_tables = names.contains(crate::session::collection::PageTable::NAME)
        && !names.contains(crate::session::collection::OverflowTable::NAME)
        && !previous.contains(crate::session::collection::PageTable::NAME);
    for name in names {
        if prepared
            && crate::session::prepared::TABLES
                .iter()
                .any(|t| t.name == name)
        {
            continue;
        }
        if windows
            && crate::session::diagnostics::TABLES
                .iter()
                .any(|table| table.name == name)
        {
            continue;
        }
        if v10_indexes && projections::V10_INDEXES.contains(&name) {
            continue;
        }
        if v12_projections && projections::V12_PROJECTIONS.contains(&name) {
            continue;
        }
        if v10_only_tables && projections::V10_TABLES.contains(&name) {
            continue;
        }
        if derived
            && crate::session::DIAGNOSTIC_TABLES.iter().any(|table| {
                table.name == name || table.indexes.iter().any(|index| index.name == name)
            })
        {
            continue;
        }
        if transformed && decimal::changed(name) {
            continue;
        }
        if !previous.contains(FACTS)
            && [FACTS, UsageAnalyticsRequestTable::INDEXES[0].name].contains(&name)
        {
            continue;
        }
        let table = upgraded.open_table(definition(name))?;
        let mut rows = table.iter()?;
        if !previous.contains(&name) {
            if name == facts::BackfillTable::NAME {
                let (key, value) = rows.next().transpose()?.ok_or_else(mismatch)?;
                if !key.value().is_empty()
                    || value.value() != facts::BackfillTable::encode(&facts::Backfill::default())?
                {
                    return Err(mismatch());
                }
            }
            if name == crate::session::TranscriptRebuildTable::NAME {
                use crate::session::{TranscriptRebuild, TranscriptRebuildTable};
                let expected = TranscriptRebuild {
                    message_after: None,
                    session_after: None,
                    messages_done: 0,
                };
                let (key, value) = rows.next().transpose()?.ok_or_else(mismatch)?;
                if !key.value().is_empty()
                    || value.value() != TranscriptRebuildTable::encode(&expected)?
                {
                    return Err(mismatch());
                }
            }
            if rows.next().is_some() {
                return Err(mismatch());
            }
            continue;
        }
        let source = original.open_table(definition(name))?;
        let mut source = source.iter()?;
        let convert = predecessor.converter(name);
        loop {
            let mut next = None;
            while let Some((key, value)) = source.next().transpose()? {
                if let Some(value) = scrub.row(name, value.value())? {
                    next = Some((key.value().to_vec(), value));
                    break;
                }
            }
            match (next, rows.next().transpose()?) {
                (None, None) => break,
                (Some((key, value)), Some((upgraded_key, upgraded_value)))
                    if key == upgraded_key.value() =>
                {
                    let mut expected = match convert {
                        Some(convert) => convert(&value)?,
                        None => value,
                    };
                    if name == SessionTable::NAME && predecessor.backfills_origins() {
                        expected = tagged(&expected, &mapped)?;
                    }
                    let same = expected == upgraded_value.value()
                        || (name == "storage_metadata"
                            && [MANIFEST, b"catalog_version"].contains(&key.as_slice()));
                    if !same {
                        return Err(mismatch());
                    }
                }
                _ => return Err(mismatch()),
            }
        }
    }
    if !previous.contains(FACTS) {
        backfilled_rows(original, upgraded)?;
    }
    Ok(())
}

fn mismatch() -> Error {
    Error::Rejected("upgraded pre-prune backup differs from its pre-upgrade copy")
}

fn stored_manifest(read: &ReadTransaction) -> Result<Vec<u8>, Error> {
    let table = read.open_table(definition("storage_metadata"))?;
    let manifest = table
        .get(MANIFEST)?
        .ok_or(Error::Incompatible("missing catalog manifest"))?;
    // All supported catalogs are subsets of the current declarations plus
    // the retired artifact tables. Do not allocate from an untrusted length.
    static MAX_BYTES: OnceLock<usize> = OnceLock::new();
    let max_bytes = MAX_BYTES.get_or_init(|| {
        native::catalog(DatabaseKind::Core)
            .manifest()
            .len()
            .max(Catalog::new(5, with_artifacts()).manifest().len())
    });
    if manifest.value().len() > *max_bytes {
        return Err(Error::Incompatible("unknown store catalog"));
    }
    Ok(manifest.value().to_vec())
}

macro_rules! frozen {
    ($convert:ident, $table:ident, $record:ident, { $($added:ident: $value:expr),* $(,)? }, { $($field:ident: $ty:ty),* $(,)? }) => {
        fn $convert(input: &[u8]) -> Result<Vec<u8>, Error> {
            let (version, body) = crate::compression::decode_framed(input)
                .map_err(|_| Error::Incompatible("domain record version"))?;
            if version != 1 {
                return Err(Error::Incompatible("domain record version"));
            }
            let mut input: &[u8] = &body;
            let record = $record {
                $($field: <$ty as Field>::decode(&mut input)?,)*
                $($added: $value,)*
            };
            if !input.is_empty() {
                return Err(Error::Incompatible("trailing domain record bytes"));
            }
            <$table as TableSpec>::encode(&record)
        }
    };
}

frozen!(session, SessionTable, Session, { usage_pruned_through: None, origin: None, scope: bound(), time_removed: None }, {
    id: LosslessString, project_id: LosslessString, workspace_id: Option<LosslessString>, parent_id: Option<LosslessString>,
    fork_session_id: Option<LosslessString>, fork_message_id: Option<LosslessString>, fork_seq: Option<i64>, directory: LosslessString,
    path: Option<LosslessString>, title: LosslessString, cost: f64, tokens_input: i64, tokens_output: i64, tokens_reasoning: i64,
    tokens_cache_read: i64, tokens_cache_write: i64, revert: Option<Document<session_revert::Revert>>,
    permission: Option<Document<permission::Ruleset>>, autonomy: Option<JsonValue>, autonomy_revision: i64, orchestration_revision: i64,
    agent: Option<LosslessString>, model: Option<Document<model::Ref>>, profile_binding: Option<Document<session_event::ProfileBinding>>,
    daybreak: Option<LosslessString>, time_created: i64, time_updated: i64, time_archived: Option<i64>, time_active: Option<i64>,
    time_pinned: Option<i64>, time_suspended: Option<i64>
});

frozen!(session_without_origin, SessionTable, Session, { origin: None, scope: bound(), time_removed: None }, {
    id: LosslessString, project_id: LosslessString, workspace_id: Option<LosslessString>, parent_id: Option<LosslessString>,
    fork_session_id: Option<LosslessString>, fork_message_id: Option<LosslessString>, fork_seq: Option<i64>, directory: LosslessString,
    path: Option<LosslessString>, title: LosslessString, cost: f64, tokens_input: i64, tokens_output: i64, tokens_reasoning: i64,
    tokens_cache_read: i64, tokens_cache_write: i64, revert: Option<Document<session_revert::Revert>>,
    permission: Option<Document<permission::Ruleset>>, autonomy: Option<JsonValue>, autonomy_revision: i64, orchestration_revision: i64,
    agent: Option<LosslessString>, model: Option<Document<model::Ref>>, profile_binding: Option<Document<session_event::ProfileBinding>>,
    daybreak: Option<LosslessString>, time_created: i64, time_updated: i64, time_archived: Option<i64>, time_active: Option<i64>,
    time_pinned: Option<i64>, time_suspended: Option<i64>, usage_pruned_through: Option<i64>
});

frozen!(session_without_scope, SessionTable, Session, { scope: bound(), time_removed: None }, {
    id: LosslessString, project_id: LosslessString, workspace_id: Option<LosslessString>, parent_id: Option<LosslessString>,
    fork_session_id: Option<LosslessString>, fork_message_id: Option<LosslessString>, fork_seq: Option<i64>, directory: LosslessString,
    path: Option<LosslessString>, title: LosslessString, cost: f64, tokens_input: i64, tokens_output: i64, tokens_reasoning: i64,
    tokens_cache_read: i64, tokens_cache_write: i64, revert: Option<Document<session_revert::Revert>>,
    permission: Option<Document<permission::Ruleset>>, autonomy: Option<JsonValue>, autonomy_revision: i64, orchestration_revision: i64,
    agent: Option<LosslessString>, model: Option<Document<model::Ref>>, profile_binding: Option<Document<session_event::ProfileBinding>>,
    daybreak: Option<LosslessString>, time_created: i64, time_updated: i64, time_archived: Option<i64>, time_active: Option<i64>,
    time_pinned: Option<i64>, time_suspended: Option<i64>, usage_pruned_through: Option<i64>, origin: Option<LosslessString>
});

fn bound() -> LosslessString {
    session_scope::Scope::Bound.as_str().into()
}

fn task(input: &[u8]) -> Result<Vec<u8>, Error> {
    task_record(input, true)
}

fn task_without_usage(input: &[u8]) -> Result<Vec<u8>, Error> {
    task_record(input, false)
}

fn task_record(input: &[u8], has_usage_anchor: bool) -> Result<Vec<u8>, Error> {
    let (version, body) = crate::compression::decode_framed(input)
        .map_err(|_| Error::Incompatible("domain record version"))?;
    if version != 1 {
        return Err(Error::Incompatible("domain record version"));
    }
    let mut input: &[u8] = &body;
    macro_rules! field {
        ($type:ty) => {
            <$type as Field>::decode(&mut input)?
        };
    }
    let session_id = field!(LosslessString);
    let parent_id = field!(LosslessString);
    let parent_assistant_message_id = field!(LosslessString);
    let tool_call_id = field!(LosslessString);
    let record = Task {
        session_id,
        parent_id,
        parent_assistant_message_id: Some(parent_assistant_message_id.clone()),
        tool_call_id: Some(tool_call_id.clone()),
        source: Some(Document::from_domain(&tool_invocation::Source::Assistant(
            tool_invocation::AssistantSource {
                message_id: session_message::Id::new(parent_assistant_message_id)
                    .map_err(|error| Error::Record(Box::new(error)))?,
                call_id: tool_call_id.clone(),
            },
        ))?),
        invocation_id: Some(tool_call_id),
        input_id: field!(LosslessString),
        description: field!(LosslessString),
        agent: field!(LosslessString),
        model: field!(Document<model::Ref>),
        prompt_digest: field!(LosslessString),
        background: field!(i64),
        delivery: field!(LosslessString),
        state: field!(LosslessString),
        progress: field!(Option<LosslessString>),
        progress_time: field!(Option<i64>),
        question_id: field!(Option<LosslessString>),
        question: field!(Option<LosslessString>),
        question_data: field!(Option<Document<domain::Json>>),
        question_time: field!(Option<i64>),
        attempt_started: field!(i64),
        owner_pid: field!(Option<i64>),
        owner_started: field!(Option<LosslessString>),
        revision: field!(i64),
        time_created: field!(i64),
        time_updated: field!(i64),
        usage_anchor: if has_usage_anchor {
            field!(Option<Document<usage_anchor::Ref>>)
        } else {
            None
        },
    };
    if !input.is_empty() {
        return Err(Error::Incompatible("trailing domain record bytes"));
    }
    <TaskTable as TableSpec>::encode(&record)
}

frozen!(job, JobTable, Job, { usage_anchor: None }, {
    id: LosslessString, session_id: LosslessString, legacy_input_id: Option<LosslessString>, trigger: LosslessString,
    requested_through_message_id: LosslessString, requested_through_seq: i64, base_context_revision: i64, target_max_input_tokens: Option<i64>,
    config_digest: Option<LosslessString>, status: LosslessString, lease_owner: Option<LosslessString>, lease_expires_at: Option<i64>, attempts: i64,
    manifest_digest: Option<LosslessString>, error_code: Option<LosslessString>, error_message: Option<LosslessString>, time_created: i64, time_started: Option<i64>, time_ended: Option<i64>
});

frozen!(request, RequestTable, Request, { usage_anchor: None, outcome: None, usage_reported: None, cache_write_reported: None }, {
    id: LosslessString, session_id: LosslessString, input_id: Option<LosslessString>, assistant_message_id: Option<LosslessString>,
    connection_identity_digest: Option<LosslessString>, source: LosslessString, agent: LosslessString, model: Document<model::Ref>,
    route_id: LosslessString, prompt_cache_key: LosslessString, system_digest: LosslessString, tool_digest: LosslessString,
    request: i64, attempts: i64, invalidation: LosslessString, continuation: LosslessString, cache_read_reported: Option<i64>,
    timing: Option<Document<provider_request::Timing>>, cost: Option<f64>, tokens: Document<token_usage::Info>, time_created: i64
});

#[cfg(test)]
mod mcp_events_tests {
    use super::{MANIFEST, Outcome, Predecessor, core, derive};
    use crate::{
        Catalog, Error, KeyPart, Metadata, Options, Store, TableDeclaration, TableSpec, backup,
        catalog::definition,
        engine::index_storage_key,
        native::{self, DatabaseKind},
        resources::{Request, RequestTable, UsageAnalyticsRequestTable},
        session::{Document, Session, SessionTable, TaskTable, codec::Field},
        tuple_key,
    };
    use redb::{
        Database, ReadOnlyDatabase, ReadableDatabase, ReadableTable, TableHandle, WriteTransaction,
    };
    use std::collections::BTreeMap;
    use std::ops::Bound;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering};
    use ycoding_schema::LosslessString;

    const ADDED: [&str; 14] = [
        "external_invocation",
        "session_admission_receipt",
        "session_admission_receipt_session_idx",
        "session_admission_receipt_notice_idx",
        "session_attachment_retirement",
        "mcp_event_subscription",
        "mcp_event_subscription_identity_idx",
        "mcp_event_subscription_session_idx",
        "mcp_event_subscription_expiry_idx",
        "mcp_event_outbox",
        "mcp_event_outbox_id_idx",
        "mcp_event_outbox_dedupe_idx",
        "mcp_event_outbox_dispatch_idx",
        "mcp_event_outbox_subscription_seq_idx",
    ];
    static NEXT: AtomicU64 = AtomicU64::new(0);
    const BOUND: &[u8] = &[
        0, 0, 0, 0, 0, 0, 0, 5, 0, b'b', 0, b'o', 0, b'u', 0, b'n', 0, b'd',
    ];

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let directory = std::env::temp_dir().join(format!(
                "ycoding-mcp-events-upgrade-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            std::fs::create_dir(&directory).unwrap();
            Self(directory)
        }

        fn path(&self) -> PathBuf {
            self.0.join("synthetic.redb")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn target() -> Catalog {
        native::catalog(DatabaseKind::Core)
    }

    fn previous() -> Catalog {
        static TABLES: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
        Catalog::new(
            1,
            TABLES.get_or_init(|| {
                super::session_diagnostics_tables()
                    .iter()
                    .chain(super::artifact_removal::TABLES)
                    .copied()
                    .filter(|table| {
                        !ADDED.contains(&table.name)
                            && !super::ADDED_SINCE_USAGE.contains(&table.name)
                            && !table.name.starts_with("session_transcript_")
                            && !table.name.starts_with("session_diagnostic_")
                    })
                    .collect()
            }),
        )
    }

    fn added_since_usage() -> Vec<&'static str> {
        super::session_diagnostics_tables()
            .iter()
            .filter(|table| {
                super::ADDED_SINCE_USAGE.contains(&table.name)
                    || table.name.starts_with("session_transcript_")
                    || table.name.starts_with("session_diagnostic_")
            })
            .flat_map(|table| {
                std::iter::once(table.name).chain(table.indexes.iter().map(|index| index.name))
            })
            .collect()
    }

    fn identity() -> Metadata {
        Metadata::new([84; 16], 7)
    }

    fn s(value: &str) -> LosslessString {
        value.into()
    }

    fn seed(path: &Path) {
        Store::initialize(path, Options::core(), previous(), identity())
            .unwrap()
            .shutdown()
            .unwrap();
        let database = Database::open(path).unwrap();
        let write = database.begin_write().unwrap();
        let owner = Session {
            id: s("ses_synthetic"),
            project_id: s("prj_synthetic"),
            workspace_id: Some(s("wrk_synthetic")),
            parent_id: None,
            fork_session_id: None,
            fork_message_id: None,
            fork_seq: None,
            directory: s("/synthetic-project"),
            path: None,
            title: s("synthetic"),
            cost: 1.5,
            tokens_input: 3,
            tokens_output: 4,
            tokens_reasoning: 5,
            tokens_cache_read: 6,
            tokens_cache_write: 7,
            revert: None,
            permission: None,
            autonomy: None,
            autonomy_revision: 0,
            orchestration_revision: 0,
            agent: Some(s("build")),
            model: None,
            profile_binding: None,
            daybreak: None,
            time_created: 10,
            time_updated: 20,
            time_archived: None,
            time_removed: None,
            time_active: None,
            time_pinned: None,
            time_suspended: None,
            usage_pruned_through: Some(2),
            origin: None,
            scope: "bound".into(),
        };
        let request = Request {
            outcome: None,
            id: s("prq_synthetic"),
            session_id: owner.id.clone(),
            input_id: None,
            assistant_message_id: None,
            connection_identity_digest: None,
            source: s("step"),
            agent: s("build"),
            model: Document::new(
                ycoding_schema::parse_json(r#"{"providerID":"synthetic","id":"model"}"#).unwrap(),
            )
            .unwrap(),
            usage_anchor: None,
            route_id: s("synthetic-route"),
            prompt_cache_key: s("synthetic-cache"),
            system_digest: s("synthetic-system"),
            tool_digest: s("synthetic-tools"),
            request: 3,
            attempts: 2,
            invalidation: s("first-request"),
            continuation: s("full"),
            usage_reported: Some(1),
            cache_read_reported: Some(1),
            cache_write_reported: None,
            timing: None,
            cost: Some(0.25),
            tokens: Document::new(
                ycoding_schema::parse_json(
                    r#"{"input":3,"output":4,"reasoning":5,"cache":{"read":6,"write":7}}"#,
                )
                .unwrap(),
            )
            .unwrap(),
            time_created: 30,
        };
        put::<SessionTable>(&write, &owner);
        put::<RequestTable>(&write, &request);
        let mut fact = derive(
            &request,
            &write.open_table(definition(SessionTable::NAME)).unwrap(),
            &write.open_table(definition(TaskTable::NAME)).unwrap(),
            false,
        )
        .unwrap()
        .unwrap();
        fact.directory = s("/synthetic-captured-project");
        fact.session_updated = 11;
        put::<UsageAnalyticsRequestTable>(&write, &fact);
        {
            let mut table = write.open_table(definition(SessionTable::NAME)).unwrap();
            let encoded = SessionTable::encode(&owner).unwrap();
            let (version, body) = crate::compression::decode_framed(&encoded).unwrap();
            assert_eq!(version, 2);
            let mut legacy = Vec::with_capacity(1 + body.len());
            legacy.push(1);
            legacy.extend_from_slice(&body);
            assert_eq!(legacy.pop(), Some(0));
            assert!(legacy.ends_with(BOUND));
            legacy.truncate(legacy.len() - BOUND.len());
            assert_eq!(legacy.pop(), Some(0));
            table
                .insert(
                    SessionTable::primary_key(&owner).as_slice(),
                    legacy.as_slice(),
                )
                .unwrap();
        }
        write.commit().unwrap();
    }

    fn put<T: TableSpec>(write: &WriteTransaction, record: &T::Record) {
        let primary = T::primary_key(record);
        write
            .open_table(definition(T::NAME))
            .unwrap()
            .insert(primary.as_slice(), T::encode(record).unwrap().as_slice())
            .unwrap();
        for index in T::INDEXES {
            if let Some(logical) = T::index_key(index, record).unwrap() {
                write
                    .open_table(definition(index.name))
                    .unwrap()
                    .insert(
                        index_storage_key(index, &logical, &primary).as_slice(),
                        primary.as_slice(),
                    )
                    .unwrap();
            }
        }
    }

    type Rows = BTreeMap<String, Vec<(Vec<u8>, Vec<u8>)>>;

    fn rows(path: &Path) -> Rows {
        let database = ReadOnlyDatabase::open(path).unwrap();
        let read = database.begin_read().unwrap();
        read.list_tables()
            .unwrap()
            .map(|table| {
                let name = table.name().to_owned();
                let values = read
                    .open_table(redb::TableDefinition::<&[u8], &[u8]>::new(&name))
                    .unwrap()
                    .iter()
                    .unwrap()
                    .map(|entry| {
                        let (key, value) = entry.unwrap();
                        (key.value().to_vec(), value.value().to_vec())
                    })
                    .collect();
                (name, values)
            })
            .collect()
    }

    fn run(path: &Path) -> Result<Outcome, Error> {
        core(path, Options::core(), |_| Ok(u64::MAX))
    }

    fn bytes(path: &Path) -> Vec<Option<Vec<u8>>> {
        [
            path.to_path_buf(),
            backup::path(path),
            backup::marker(path),
            backup::upgrade_path(path),
            backup::upgrade_path(&backup::path(path)),
        ]
        .iter()
        .map(|path| std::fs::read(path).ok())
        .collect()
    }

    #[test]
    fn previous_current_manifest_requires_an_explicit_backed_up_upgrade() {
        let fixture = Fixture::new();
        let path = fixture.path();
        seed(&path);
        assert_eq!(previous().tables().len(), 56);
        assert_ne!(
            previous().manifest(),
            target().manifest(),
            "Events must extend the current native catalog"
        );
        assert!(Store::open(&path, Options::core(), target()).is_err());
        let before = rows(&path);
        assert_eq!(
            run(&path).unwrap(),
            Outcome::Upgraded(Predecessor::BeforeMcpEvents)
        );
        assert_eq!(rows(&backup::upgrade_path(&path)), before);
        let after = rows(&path);
        let removed = super::artifact_removal::TABLES
            .iter()
            .flat_map(|table| {
                std::iter::once(table.name).chain(table.indexes.iter().map(|index| index.name))
            })
            .collect::<Vec<_>>();
        for (name, records) in &before {
            if removed.contains(&name.as_str()) {
                assert!(!after.contains_key(name), "{name}");
                continue;
            }
            if name == "storage_metadata" {
                assert_eq!(
                    records
                        .iter()
                        .filter(|(key, _)| key != MANIFEST && key != b"catalog_version")
                        .collect::<Vec<_>>(),
                    after[name]
                        .iter()
                        .filter(|(key, _)| key != MANIFEST && key != b"catalog_version")
                        .collect::<Vec<_>>()
                );
                assert_eq!(
                    after[name]
                        .iter()
                        .find(|(key, _)| key == b"catalog_version")
                        .map(|(_, value)| value.clone()),
                    Some(target().version.to_be_bytes().to_vec())
                );
                continue;
            }
            if name == SessionTable::NAME {
                let current = records
                    .iter()
                    .map(|(key, value)| {
                        let (version, body) = crate::compression::decode_framed(value).unwrap();
                        assert_eq!(version, 1);
                        (
                            key.clone(),
                            crate::compression::encode_framed(
                                2,
                                &[body.as_ref(), &[0], BOUND, &[0]].concat(),
                            )
                            .unwrap(),
                        )
                    })
                    .collect::<Vec<_>>();
                assert_eq!(&after[name], &current, "{name}");
                continue;
            }
            assert_eq!(&after[name], records, "{name}");
        }
        let added = ADDED
            .iter()
            .copied()
            .chain(added_since_usage())
            .chain(super::projections::V10_INDEXES)
            .chain(super::projections::V12_PROJECTIONS)
            .chain(
                crate::session::diagnostics::TABLES
                    .iter()
                    .chain(crate::session::prepared::TABLES)
                    .map(|t| t.name),
            )
            .chain([
                "coordination_work_archive",
                "coordination_work_archive_task_idx",
            ])
            .collect::<Vec<_>>();
        assert_eq!(after.len(), before.len() + added.len() - removed.len());
        for name in added {
            let cursor = matches!(
                name,
                "usage_fact_backfill"
                    | "session_transcript_rebuild"
                    | "session_diagnostic_request"
                    | "session_diagnostic_request_step_idx"
            );
            assert_eq!(after[name].len(), usize::from(cursor), "{name}");
        }
        let store = Store::open(&path, Options::core(), target()).unwrap();
        assert_eq!(store.metadata(), &identity());
        let snapshot = store.snapshot().unwrap();
        let owner = snapshot
            .get::<SessionTable>(&tuple_key(&[KeyPart::String(&s("ses_synthetic"))]))
            .unwrap()
            .unwrap();
        assert_eq!(owner.usage_pruned_through, Some(2));
        assert_eq!(
            snapshot
                .scan::<RequestTable>(Bound::Unbounded, Bound::Unbounded, 2)
                .unwrap()[0]
                .attempts,
            2
        );
        let facts = snapshot
            .scan::<UsageAnalyticsRequestTable>(Bound::Unbounded, Bound::Unbounded, 2)
            .unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].directory, s("/synthetic-captured-project"));
        assert_eq!(facts[0].session_updated, 11);
        drop(snapshot);
        store.shutdown().unwrap();
        let before_reopen = bytes(&path);
        assert_eq!(run(&path).unwrap(), Outcome::Current);
        assert_eq!(run(&path).unwrap(), Outcome::Current);
        assert_eq!(bytes(&path), before_reopen);
    }

    #[test]
    fn diagnostic_migration_refuses_extraneous_index_before_catalog_commit() {
        let fixture = Fixture::new();
        let path = fixture.path();
        let predecessor = Predecessor::ActiveTranscript;
        let catalog = predecessor.catalog().unwrap();
        Store::initialize(&path, Options::core(), catalog, identity())
            .unwrap()
            .shutdown()
            .unwrap();
        let database = Database::open(&path).unwrap();
        let tx = database.begin_write().unwrap();
        tx.open_table(definition("session_diagnostic_request_sample_idx"))
            .unwrap()
            .insert(b"unexpected".as_slice(), b"orphan".as_slice())
            .unwrap();
        tx.commit().unwrap();
        assert!(
            super::migrate(&database, predecessor, None).is_err(),
            "conversion accepted extra diagnostic index entry"
        );
        assert_eq!(
            super::stored_manifest(&database.begin_read().unwrap()).unwrap(),
            catalog.manifest()
        );
    }

    #[test]
    fn migrated_diagnostic_backup_rejects_missing_rows_and_extraneous_indexes() {
        let fixture = Fixture::new();
        let path = fixture.path();
        seed(&path);
        let predecessor = Predecessor::BeforeMcpEvents;
        assert_eq!(run(&path).unwrap(), Outcome::Upgraded(predecessor));
        let before = ReadOnlyDatabase::open(backup::upgrade_path(&path)).unwrap();
        let after = Database::open(&path).unwrap();
        let verify = || {
            super::migrated_rows(
                &before.begin_read().unwrap(),
                &after.begin_read().unwrap(),
                predecessor,
                target(),
                super::decimal::Budget::default(),
            )
        };
        verify().unwrap();
        let tx = after.begin_write().unwrap();
        tx.open_table(definition("session_diagnostic_message_skill_idx"))
            .unwrap()
            .insert(b"extra".as_slice(), b"unexpected".as_slice())
            .unwrap();
        tx.commit().unwrap();
        assert!(verify().is_err());
        let tx = after.begin_write().unwrap();
        tx.open_table(definition("session_diagnostic_message_skill_idx"))
            .unwrap()
            .remove(b"extra".as_slice())
            .unwrap();
        tx.open_table(definition("session_diagnostic_request"))
            .unwrap()
            .pop_first()
            .unwrap()
            .unwrap();
        tx.commit().unwrap();
        assert!(verify().is_err());
    }

    #[test]
    fn migrated_backup_requires_exact_initial_transcript_rebuild_marker() {
        use crate::session::{TranscriptRebuild, TranscriptRebuildTable};

        let fixture = Fixture::new();
        let path = fixture.path();
        let original = fixture.0.join("original.redb");
        let predecessor = Predecessor::ProviderQuota;
        Store::initialize(
            &path,
            Options::core(),
            predecessor.catalog().unwrap(),
            identity(),
        )
        .unwrap()
        .shutdown()
        .unwrap();
        std::fs::copy(&path, &original).unwrap();
        let before = Database::open(&original).unwrap();
        let after = Database::open(&path).unwrap();
        super::migrate(&after, predecessor, None).unwrap();
        let verify = || {
            super::migrated_rows(
                &before.begin_read().unwrap(),
                &after.begin_read().unwrap(),
                predecessor,
                target(),
                super::decimal::Budget::default(),
            )
        };
        assert!(verify().is_ok(), "valid migrated marker must be accepted");
        let valid = TranscriptRebuildTable::encode(&TranscriptRebuild {
            message_after: None,
            session_after: None,
            messages_done: 0,
        })
        .unwrap();
        let mutate = |key: &[u8], value: Option<&[u8]>| {
            let tx = after.begin_write().unwrap();
            {
                let mut table = tx
                    .open_table(definition(TranscriptRebuildTable::NAME))
                    .unwrap();
                if let Some(value) = value {
                    table.insert(key, value).unwrap();
                } else {
                    table.remove(key).unwrap();
                }
            }
            tx.commit().unwrap();
        };
        mutate(&[], None);
        assert!(verify().is_err(), "missing marker must be rejected");
        mutate(&[], Some(b"tampered"));
        assert!(verify().is_err(), "tampered marker must be rejected");
        mutate(&[], Some(&valid));
        mutate(b"extra", Some(&valid));
        assert!(verify().is_err(), "additional rows must be rejected");
    }

    #[test]
    fn immediate_pre_external_catalog_has_a_pinned_upgrade() {
        let catalog = Catalog::new(6, super::before_external_invocation_tables());
        assert_eq!(
            Predecessor::identify(&catalog.manifest()).unwrap(),
            Predecessor::BeforeExternalInvocation
        );
    }

    #[test]
    fn immediate_pre_provider_quota_catalog_upgrades_to_current_with_new_tables() {
        let predecessor = Catalog::new(6, super::before_provider_quota_tables());
        assert_eq!(
            Predecessor::identify(&predecessor.manifest()).unwrap(),
            Predecessor::UsageFacts
        );
        let fixture = Fixture::new();
        let path = fixture.path();
        let store = Store::initialize(&path, Options::core(), predecessor, identity()).unwrap();
        let task = super::Task {
            session_id: s("ses_child"),
            parent_id: s("ses_parent"),
            parent_assistant_message_id: Some(s("msg_parent")),
            tool_call_id: Some(s("call_child")),
            source: Some(
                Document::from_domain(&ycoding_schema::tool_invocation::Source::Assistant(
                    ycoding_schema::tool_invocation::AssistantSource {
                        message_id: ycoding_schema::session_message::Id::new("msg_parent").unwrap(),
                        call_id: s("call_child"),
                    },
                ))
                .unwrap(),
            ),
            invocation_id: Some(s("call_child")),
            input_id: s("input_child"),
            description: s("Child task"),
            agent: s("build"),
            model: Document::new(
                ycoding_schema::parse_json(r#"{"providerID":"test","id":"test"}"#).unwrap(),
            )
            .unwrap(),
            prompt_digest: s("digest"),
            background: 1,
            delivery: s("steer"),
            state: s("running"),
            progress: None,
            progress_time: None,
            question_id: None,
            question: None,
            question_data: None,
            question_time: None,
            attempt_started: 1,
            owner_pid: None,
            owner_started: None,
            revision: 1,
            time_created: 1,
            time_updated: 1,
            usage_anchor: None,
        };
        let seeded_task = task.clone();
        store
            .submit(move |tx| {
                crate::project::ProjectTable::insert(
                    tx,
                    &crate::project::Project {
                        id: s("prj_synthetic"),
                        worktree: s("/synthetic-project"),
                        vcs: None,
                        name: None,
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        commands: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: Vec::new(),
                    },
                )?;
                let make_session = |id: &str, parent_id: Option<&str>| Session {
                    id: s(id),
                    project_id: s("prj_synthetic"),
                    workspace_id: None,
                    parent_id: parent_id.map(s),
                    fork_session_id: None,
                    fork_message_id: None,
                    fork_seq: None,
                    directory: s("/synthetic-project"),
                    path: None,
                    title: s(id),
                    cost: 0.0,
                    tokens_input: 0,
                    tokens_output: 0,
                    tokens_reasoning: 0,
                    tokens_cache_read: 0,
                    tokens_cache_write: 0,
                    revert: None,
                    permission: None,
                    autonomy: None,
                    autonomy_revision: 0,
                    orchestration_revision: 0,
                    agent: Some(s("build")),
                    model: None,
                    profile_binding: None,
                    daybreak: None,
                    time_created: 1,
                    time_updated: 1,
                    time_archived: None,
                    time_removed: None,
                    time_active: None,
                    time_pinned: None,
                    time_suspended: None,
                    usage_pruned_through: None,
                    origin: None,
                    scope: super::bound(),
                };
                SessionTable::insert(tx, &make_session("ses_parent", None))?;
                SessionTable::insert(tx, &make_session("ses_child", Some("ses_parent")))?;
                TaskTable::insert(tx, &seeded_task)
            })
            .unwrap()
            .wait()
            .unwrap();
        store.shutdown().unwrap();
        assert!(Store::open(&path, Options::core(), target()).is_err());
        assert_eq!(
            run(&path).unwrap(),
            Outcome::Upgraded(Predecessor::UsageFacts)
        );
        let store = Store::open(&path, Options::core(), target()).unwrap();
        assert_eq!(store.metadata(), &identity());
        assert_eq!(
            store
                .snapshot()
                .unwrap()
                .get::<TaskTable>(&TaskTable::primary_key(&task))
                .unwrap(),
            Some(task)
        );
        store.shutdown().unwrap();
        assert_eq!(run(&path).unwrap(), Outcome::Current);
    }

    #[test]
    fn current_and_additive_predecessors_attach_no_legacy_row_converters() {
        for predecessor in [
            Predecessor::UsageFacts,
            Predecessor::ProviderQuota,
            Predecessor::ActiveTranscript,
            Predecessor::SessionDiagnostics,
            Predecessor::ReadProjections,
            Predecessor::WorkArchive,
            Predecessor::DurableProjections,
            Predecessor::DiagnosticWindows,
            Predecessor::PreparedSessions,
        ] {
            for table in target().tables() {
                assert!(
                    predecessor.converter(table.name).is_none(),
                    "{predecessor:?} must not apply a legacy row converter to {}",
                    table.name
                );
            }
            assert!(!predecessor.backfills_origins());
        }
    }

    #[test]
    fn v10_read_projections_upgrades_cleanly_with_populated_rows_and_projections() {
        populated_upgrade(Predecessor::ReadProjections, 10);
    }

    #[test]
    fn v11_work_archive_upgrades_cleanly_with_populated_rows_and_projections() {
        populated_upgrade(Predecessor::WorkArchive, 11);
    }

    #[test]
    fn v12_durable_projections_upgrade_preserves_populated_sessions_and_tasks() {
        assert_eq!(target().version, 14);
        populated_upgrade(Predecessor::DurableProjections, 12);
    }

    #[test]
    fn isolation_v13_upgrade_preserves_session_task_and_prepares_winning_status() {
        assert_eq!(target().version, 14);
        populated_upgrade(Predecessor::DiagnosticWindows, 13);
    }

    fn populated_upgrade(source: Predecessor, version: u64) {
        let fixture = Fixture::new();
        let path = fixture.path();
        let previous = source.catalog().unwrap();
        assert_eq!(previous.version, version);
        let store = Store::initialize(&path, Options::core(), previous, identity()).unwrap();
        let task = super::Task {
            session_id: s("ses_child"),
            parent_id: s("ses_parent"),
            parent_assistant_message_id: Some(s("msg_parent")),
            tool_call_id: Some(s("call_child")),
            source: Some(
                Document::from_domain(&ycoding_schema::tool_invocation::Source::Assistant(
                    ycoding_schema::tool_invocation::AssistantSource {
                        message_id: ycoding_schema::session_message::Id::new("msg_parent").unwrap(),
                        call_id: s("call_child"),
                    },
                ))
                .unwrap(),
            ),
            invocation_id: Some(s("call_child")),
            input_id: s("input_child"),
            description: s("Child task"),
            agent: s("build"),
            model: Document::new(
                ycoding_schema::parse_json(r#"{"providerID":"openai","id":"gpt-5"}"#).unwrap(),
            )
            .unwrap(),
            prompt_digest: s("digest"),
            background: 1,
            delivery: s("steer"),
            state: s("running"),
            progress: None,
            progress_time: None,
            question_id: None,
            question: None,
            question_data: None,
            question_time: None,
            attempt_started: 1,
            owner_pid: None,
            owner_started: None,
            revision: 1,
            time_created: 1,
            time_updated: 1,
            usage_anchor: None,
        };
        let large_text = "x".repeat(120 * 1024);
        let pending = crate::session::Pending {
            id: s("msg_large"),
            session_id: s("ses_parent"),
            admitted_seq: 1,
            type_: s("user"),
            delivery: Some(s("steer")),
            time_created: 10,
            data: ycoding_schema::parse_json(&format!(r#"{{"text":"{large_text}"}}"#)).unwrap(),
        };
        let todo = crate::session::Todo {
            session_id: s("ses_parent"),
            position: 0,
            content: s(&large_text),
            status: s("pending"),
            priority: s("high"),
            time_created: 10,
            time_updated: 10,
        };
        let digest = "a".repeat(64);
        let attachment_json = format!(
            r#"{{"text":"see file","files":[{{"mime":"text/plain","name":"note.txt","content":{{"type":"managed","digest":"{digest}","bytes":12,"path":"attachments/sha256/aa/{digest}"}}}}]}}"#
        );
        let message = crate::session::Message {
            id: s("msg_attach"),
            session_id: s("ses_parent"),
            type_: s("user"),
            seq: 1,
            time_created: 11,
            time_updated: 11,
            data: ycoding_schema::parse_json(&attachment_json).unwrap(),
        };
        let incident = crate::model_incident::Incident {
            id: s("inc_0001"),
            time_created: 7_200_123,
            kind: s("guardrail-rejected"),
            provider_id: s("openai"),
            model_id: s("gpt-5"),
            variant: None,
            profile: None,
            agent: s("build"),
            project_id: s("prj_synthetic"),
            session_id: s("ses_parent"),
            request_id: Some(s("grq_001")),
            category: s("ordinary"),
            rule_ids: Document::new(
                ycoding_schema::parse_json(r#"["standard.review.force-push"]"#).unwrap(),
            )
            .unwrap(),
            target: None,
            decided_by: Some(s("client")),
        };
        let seeded_task = task.clone();
        let seeded_pending = pending.clone();
        let seeded_todo = todo.clone();
        let seeded_message = message.clone();
        let seeded_incident = incident.clone();
        store
            .submit(move |tx| {
                crate::project::ProjectTable::insert(
                    tx,
                    &crate::project::Project {
                        id: s("prj_synthetic"),
                        worktree: s("/synthetic-project"),
                        vcs: None,
                        name: None,
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        commands: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: Vec::new(),
                    },
                )?;
                let make_session = |id: &str, parent_id: Option<&str>| Session {
                    id: s(id),
                    project_id: s("prj_synthetic"),
                    workspace_id: None,
                    parent_id: parent_id.map(s),
                    fork_session_id: None,
                    fork_message_id: None,
                    fork_seq: None,
                    directory: s("/synthetic-project"),
                    path: None,
                    title: s(id),
                    cost: 0.0,
                    tokens_input: 0,
                    tokens_output: 0,
                    tokens_reasoning: 0,
                    tokens_cache_read: 0,
                    tokens_cache_write: 0,
                    revert: None,
                    permission: None,
                    autonomy: None,
                    autonomy_revision: 0,
                    orchestration_revision: 0,
                    agent: Some(s("build")),
                    model: None,
                    profile_binding: None,
                    daybreak: None,
                    time_created: 1,
                    time_updated: 1,
                    time_archived: None,
                    time_removed: None,
                    time_active: None,
                    time_pinned: None,
                    time_suspended: None,
                    usage_pruned_through: None,
                    origin: None,
                    scope: super::bound(),
                };
                SessionTable::insert(tx, &make_session("ses_parent", None))?;
                SessionTable::insert(tx, &make_session("ses_child", Some("ses_parent")))?;
                TaskTable::insert(tx, &seeded_task)?;
                crate::session::append(tx, &crate::session::NewEvent {
                    id:s("evt_position"), aggregate_id:s("ses_parent"), created:1,
                    type_:s("session.provider.request.recorded.1"),
                    data:ycoding_schema::parse_json(r#"{"id":"prq_position"}"#).unwrap(),
                },None)?;
                crate::session::PendingTable::insert(tx, &seeded_pending)?;
                crate::session::TodoTable::insert(tx, &seeded_todo)?;
                crate::session::MessageTable::insert(tx, &seeded_message)?;
                for (seq, kind, data) in [
                    (2, "skill", r#"{"skill":"alpha","name":"alpha","text":"example","time":{"created":1}}"#),
                    (3, "compaction", r#"{"jobID":"cmp_one","status":"completed","time":{"created":2},"metrics":{"inputTokens":105,"retainedTokens":5}}"#),
                ] {
                    crate::session::MessageTable::insert(tx, &crate::session::Message {
                        id: format!("msg_{seq}").into(), type_: s(kind), seq,
                        data: ycoding_schema::parse_json(data).unwrap(), ..seeded_message.clone()
                    })?;
                }
                crate::model_incident::IncidentTable::insert(tx, &seeded_incident)
            })
            .unwrap()
            .wait()
            .unwrap();
        store.shutdown().unwrap();
        assert!(Store::open(&path, Options::core(), target()).is_err());
        assert_eq!(run(&path).unwrap(), Outcome::Upgraded(source));
        let store = Store::open(&path, Options::core(), target()).unwrap();
        let snapshot = store.snapshot().unwrap();
        assert_eq!(
            snapshot
                .get::<TaskTable>(&TaskTable::primary_key(&task))
                .unwrap(),
            Some(task)
        );
        assert!(
            snapshot
                .get::<SessionTable>(&tuple_key(&[KeyPart::String(&s("ses_parent"))]))
                .unwrap()
                .is_some()
        );
        use crate::session::diagnostics::{HistoryTable, SkillTable, TotalsTable};
        let totals = snapshot
            .get::<TotalsTable>(&tuple_key(&[KeyPart::String(&s("ses_parent"))]))
            .unwrap()
            .unwrap();
        assert_eq!((totals.count, totals.completed, totals.saved), (1, 1, 100));
        let history = snapshot
            .scan::<HistoryTable>(Bound::Unbounded, Bound::Unbounded, 2)
            .unwrap();
        assert_eq!(history.len(), 1);
        let skills = snapshot
            .scan::<SkillTable>(Bound::Unbounded, Bound::Unbounded, 3)
            .unwrap();
        assert_eq!(skills.len(), 2);
        use crate::session::prepared::{BarrierTable, ResetTable, WinnerTable};
        let positions = snapshot
            .scan::<ResetTable>(Bound::Unbounded, Bound::Unbounded, 2)
            .unwrap();
        assert_eq!(positions.len(), 1);
        assert_eq!(positions[0].id.as_str(), Some("prq_position"));
        assert_eq!(positions[0].position, 0);
        let winners = snapshot
            .scan::<WinnerTable>(Bound::Unbounded, Bound::Unbounded, 2)
            .unwrap();
        assert_eq!(winners.len(), 1);
        assert_eq!(winners[0].content.as_str(), Some("example"));
        assert_eq!(
            snapshot
                .scan::<BarrierTable>(Bound::Unbounded, Bound::Unbounded, 2)
                .unwrap()
                .len(),
            1
        );
        let pending_rows =
            crate::session::collection::pending(&snapshot, &s("ses_parent")).unwrap();
        assert_eq!(pending_rows, vec![pending]);
        let todo_rows = crate::session::collection::todos(&snapshot, &s("ses_parent")).unwrap();
        assert_eq!(todo_rows.len(), 1);
        assert_eq!(todo_rows[0].content, todo.content);
        let overflows = snapshot
            .scan::<crate::session::collection::OverflowTable>(
                Bound::Unbounded,
                Bound::Unbounded,
                10,
            )
            .unwrap();
        assert_eq!(overflows.len(), 2);
        let found_attachment =
            crate::session::attachment::find(&snapshot, &s("ses_parent"), &s(&digest))
                .unwrap()
                .unwrap();
        assert_eq!(found_attachment.mime, s("text/plain"));
        let rollups = snapshot
            .scan::<crate::model_incident::RollupTable>(Bound::Unbounded, Bound::Unbounded, 10)
            .unwrap();
        assert_eq!(rollups.len(), 2);
        let buckets = snapshot
            .scan::<crate::model_incident::BucketTable>(Bound::Unbounded, Bound::Unbounded, 10)
            .unwrap();
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].rejected, 1);
        let guidance_rows = snapshot
            .scan::<crate::model_incident::GuidanceRequestTable>(
                Bound::Unbounded,
                Bound::Unbounded,
                10,
            )
            .unwrap();
        assert_eq!(guidance_rows.len(), 1);
        assert_eq!(guidance_rows[0].rule_mask, 1 << 2);
        drop(snapshot);
        store.shutdown().unwrap();
        assert_eq!(run(&path).unwrap(), Outcome::Current);
    }

    #[test]
    fn legacy_task_upgrade_preserves_assistant_identity_and_adds_canonical_source() {
        let mut input = vec![1];
        macro_rules! push {
            ($value:expr) => {
                Field::encode(&$value, &mut input).unwrap()
            };
        }
        push!(LosslessString::from("child"));
        push!(LosslessString::from("parent"));
        push!(LosslessString::from("msg_parent"));
        push!(LosslessString::from("call_child"));
        push!(LosslessString::from("input_child"));
        push!(LosslessString::from("Child task"));
        push!(LosslessString::from("build"));
        push!(
            Document::<ycoding_schema::model::Ref>::new(
                ycoding_schema::parse_json(r#"{"providerID":"test","id":"test"}"#).unwrap()
            )
            .unwrap()
        );
        push!(LosslessString::from("digest"));
        push!(1i64);
        push!(LosslessString::from("steer"));
        push!(LosslessString::from("running"));
        push!(Option::<LosslessString>::None);
        push!(Option::<i64>::None);
        push!(Option::<LosslessString>::None);
        push!(Option::<LosslessString>::None);
        push!(Option::<Document<ycoding_schema::domain::Json>>::None);
        push!(Option::<i64>::None);
        push!(1i64);
        push!(Option::<i64>::None);
        push!(Option::<LosslessString>::None);
        push!(1i64);
        push!(1i64);
        push!(1i64);
        push!(Option::<Document<ycoding_schema::usage_anchor::Ref>>::None);
        let row = TaskTable::decode(&super::task(&input).unwrap()).unwrap();
        assert_eq!(
            row.parent_assistant_message_id
                .as_ref()
                .and_then(LosslessString::as_str),
            Some("msg_parent")
        );
        assert_eq!(
            row.tool_call_id.as_ref().and_then(LosslessString::as_str),
            Some("call_child")
        );
        assert_eq!(
            row.invocation_id.as_ref().and_then(LosslessString::as_str),
            Some("call_child")
        );
        assert_eq!(
            row.source.unwrap().domain().unwrap(),
            ycoding_schema::tool_invocation::Source::Assistant(
                ycoding_schema::tool_invocation::AssistantSource {
                    message_id: ycoding_schema::session_message::Id::new("msg_parent").unwrap(),
                    call_id: "call_child".into(),
                }
            )
        );
    }

    #[test]
    fn low_space_and_free_space_failure_preserve_the_previous_current_store_byte_for_byte() {
        for unavailable in [false, true] {
            let fixture = Fixture::new();
            let path = fixture.path();
            seed(&path);
            let before = bytes(&path);
            let result = core(&path, Options::core(), |_| {
                if unavailable {
                    return Err(Error::Rejected("synthetic free-space failure"));
                }
                Ok(0)
            });
            if unavailable {
                assert!(matches!(
                    result,
                    Err(Error::Rejected("synthetic free-space failure"))
                ));
            } else {
                assert!(matches!(
                    result,
                    Err(Error::Domain {
                        kind: "backup_space",
                        ..
                    })
                ));
            }
            assert_eq!(bytes(&path), before);
        }
    }

    #[test]
    fn corrupt_or_non_file_backup_is_never_replaced_and_blocks_the_upgrade() {
        for directory in [false, true] {
            let fixture = Fixture::new();
            let path = fixture.path();
            seed(&path);
            let copy = backup::upgrade_path(&path);
            if directory {
                std::fs::create_dir(&copy).unwrap();
            }
            if !directory {
                std::fs::write(&copy, b"synthetic corrupt backup").unwrap();
            }
            let before = bytes(&path);
            assert!(run(&path).is_err());
            assert_eq!(bytes(&path), before);
            assert_eq!(copy.is_dir(), directory);
        }
    }

    #[test]
    fn unknown_manifest_and_corrupt_source_are_refused_without_a_backup_or_write() {
        for corrupt in [false, true] {
            let fixture = Fixture::new();
            let path = fixture.path();
            if corrupt {
                std::fs::write(&path, b"synthetic corrupt database").unwrap();
            }
            if !corrupt {
                seed(&path);
                let database = Database::open(&path).unwrap();
                let write = database.begin_write().unwrap();
                write
                    .open_table(definition("storage_metadata"))
                    .unwrap()
                    .insert(MANIFEST, b"synthetic unknown catalog".as_slice())
                    .unwrap();
                write.commit().unwrap();
            }
            let before = bytes(&path);
            assert!(run(&path).is_err());
            assert_eq!(bytes(&path), before);
        }
    }

    #[test]
    fn a_recognized_manifest_with_a_missing_table_or_wrong_metadata_is_refused_without_writes() {
        for missing in [false, true] {
            let fixture = Fixture::new();
            let path = fixture.path();
            seed(&path);
            let database = Database::open(&path).unwrap();
            let write = database.begin_write().unwrap();
            if missing {
                assert!(write.delete_table(definition("session_usage")).unwrap());
            }
            if !missing {
                write
                    .open_table(definition("storage_metadata"))
                    .unwrap()
                    .insert(
                        b"record_codec_version".as_slice(),
                        999u64.to_be_bytes().as_slice(),
                    )
                    .unwrap();
            }
            write.commit().unwrap();
            drop(database);
            let before = bytes(&path);
            assert!(run(&path).is_err());
            assert_eq!(bytes(&path), before);
        }
    }

    #[test]
    fn a_different_synthetic_database_is_not_accepted_as_the_pre_upgrade_backup() {
        let fixture = Fixture::new();
        let path = fixture.path();
        seed(&path);
        Store::initialize(
            backup::upgrade_path(&path),
            Options::core(),
            previous(),
            Metadata::new([85; 16], 7),
        )
        .unwrap()
        .shutdown()
        .unwrap();
        let before = bytes(&path);
        assert!(run(&path).is_err());
        assert_eq!(bytes(&path), before);
    }

    #[test]
    fn previous_current_pre_prune_snapshot_keeps_its_own_copy_and_is_resealed() {
        let fixture = Fixture::new();
        let path = fixture.path();
        seed(&path);
        let store = Store::open(&path, Options::core(), previous()).unwrap();
        assert_eq!(
            store.prepare_pruning(1_000, |_| Ok(u64::MAX)).unwrap(),
            backup::Status::Ready
        );
        store.shutdown().unwrap();
        let original_backup = rows(&backup::path(&path));
        assert_eq!(
            run(&path).unwrap(),
            Outcome::Upgraded(Predecessor::BeforeMcpEvents)
        );
        assert_eq!(
            rows(&backup::upgrade_path(&backup::path(&path))),
            original_backup
        );
        let store = Store::open(&path, Options::core(), target()).unwrap();
        assert_eq!(
            store.prepare_pruning(1_001, |_| Ok(u64::MAX)).unwrap(),
            backup::Status::Ready
        );
        store.shutdown().unwrap();
        let restored = fixture.0.join("synthetic-restored.redb");
        std::fs::copy(backup::path(&path), &restored).unwrap();
        Store::open(&restored, Options::core(), target())
            .unwrap()
            .shutdown()
            .unwrap();
        let before = bytes(&path);
        assert_eq!(run(&path).unwrap(), Outcome::Current);
        assert_eq!(bytes(&path), before);
    }

    #[test]
    fn failed_preservation_of_the_pre_prune_copy_keeps_the_original_backup_and_marker() {
        let fixture = Fixture::new();
        let path = fixture.path();
        seed(&path);
        let store = Store::open(&path, Options::core(), previous()).unwrap();
        assert_eq!(
            store.prepare_pruning(1_000, |_| Ok(u64::MAX)).unwrap(),
            backup::Status::Ready
        );
        store.shutdown().unwrap();
        std::fs::create_dir(backup::upgrade_path(&backup::path(&path))).unwrap();
        let before = bytes(&path);
        assert!(run(&path).is_err());
        let after = bytes(&path);
        assert_eq!(after[..3], before[..3]);
        assert_eq!(after[4], before[4]);
    }
}
