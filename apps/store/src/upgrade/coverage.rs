use super::{
    BATCH, Budget, Database, DatabaseKind, Error, FreeBytes, Metadata, Options, Path,
    ReadTransaction, ReadableDatabase, ReadableTable, RequestTable, TableSpec,
    UsageAnalyticsRequestTable, backup, commit_error, definition, inspect, mismatch, native,
};
use crate::usage_cells::{CellTable, LeafTable, SampleTable, UnpricedTable, coverage};
use redb::{Durability, WriteTransaction};
use std::ops::Bound;

pub(super) struct Plan {
    primary: bool,
    history: bool,
}

const REQUESTS: [&str; 2] = [RequestTable::NAME, UsageAnalyticsRequestTable::NAME];

fn alpha(bytes: &[u8]) -> bool {
    bytes.first().is_some_and(|tag| tag & 0x7f == 4)
}

fn needed(read: &ReadTransaction) -> Result<bool, Error> {
    let current = coverage::current(read)?;
    for name in REQUESTS {
        let table = read.open_table(definition(name))?;
        if current {
            if [table.first()?, table.last()?]
                .into_iter()
                .flatten()
                .any(|(_, row)| alpha(row.value()))
            {
                return Ok(true);
            }
            continue;
        }
        for entry in table.iter()? {
            if alpha(entry?.1.value()) {
                return Ok(true);
            }
        }
    }
    if current {
        return Ok(false);
    }
    coverage::has_expanded(read)
}

impl Plan {
    pub(super) fn inspect(path: &Path, read: &ReadTransaction) -> Result<Self, Error> {
        let history = backup::path(path);
        Ok(Self {
            primary: needed(read)?,
            history: history.try_exists()? && needed(&backup::open_copy(&history)?.begin_read()?)?,
        })
    }

    pub(super) fn empty(&self) -> bool {
        !self.primary && !self.history
    }

    pub(super) fn preserve(
        &self,
        path: &Path,
        source: &Path,
        read: &ReadTransaction,
        metadata: &Metadata,
        storage: &Budget,
        free: FreeBytes<'_>,
    ) -> Result<(), Error> {
        storage.admit()?;
        let catalog = native::catalog(DatabaseKind::Core);
        if self.primary {
            backup::preserve(
                read,
                source,
                &backup::coverage_upgrade_path(path),
                catalog,
                metadata,
                free,
                storage,
            )?;
        }
        if self.history {
            let history = backup::path(path);
            let file = backup::open_copy(&history)?;
            backup::preserve(
                &file.begin_read()?,
                &history,
                &backup::coverage_upgrade_path(&history),
                catalog,
                metadata,
                free,
                storage,
            )?;
        }
        Ok(())
    }

    pub(super) fn apply(
        self,
        path: &Path,
        source: &Path,
        metadata: &Metadata,
        storage: &Budget,
        options: Options,
    ) -> Result<(), Error> {
        let catalog = native::catalog(DatabaseKind::Core);
        let convert = |file: &Path| {
            let db = storage.open(
                file,
                Database::builder().set_cache_size(options.cache_bytes),
            )?;
            if inspect(&db.begin_read()?, catalog)? != *metadata {
                return Err(mismatch());
            }
            let mut write = db.begin_write()?;
            write.set_durability(Durability::Immediate)?;
            write.set_quick_repair(true);
            for name in REQUESTS.into_iter().chain(coverage::TABLES) {
                rewrite(&write, name)?;
            }
            coverage::mark_converted(&write)?;
            write.commit().map_err(commit_error)?;
            db.close()?;
            Ok(())
        };
        if self.history {
            let history = backup::path(path);
            backup::recover(&history, storage, convert)?;
            backup::reseal(path, catalog, metadata, storage)?;
        }
        if self.primary {
            convert(source)?;
        }
        Ok(())
    }
}

fn rewrite(write: &WriteTransaction, name: &'static str) -> Result<(), Error> {
    let mut table = write.open_table(definition(name))?;
    let mut after: Option<Vec<u8>> = None;
    loop {
        let mut changed = Vec::new();
        let mut count = 0;
        let lower = after.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
        let mut last = None;
        for entry in table.range((lower, Bound::Unbounded))?.take(BATCH) {
            let (key, value) = entry?;
            let bytes = value.value();
            let key = key.value();
            count += 1;
            if count == BATCH {
                last = Some(key.to_vec());
            }
            let replacement = if REQUESTS.contains(&name) {
                if !alpha(bytes) {
                    continue;
                }
                match name {
                    RequestTable::NAME => convert::<RequestTable>(write, key, bytes)?,
                    _ => convert::<UsageAnalyticsRequestTable>(write, key, bytes)?,
                }
            } else {
                if !coverage::expanded(name, bytes)? {
                    continue;
                }
                match name {
                    CellTable::NAME => convert::<CellTable>(write, key, bytes)?,
                    LeafTable::NAME => convert::<LeafTable>(write, key, bytes)?,
                    SampleTable::NAME => convert::<SampleTable>(write, key, bytes)?,
                    UnpricedTable::NAME => convert::<UnpricedTable>(write, key, bytes)?,
                    _ => return Err(mismatch()),
                }
            };
            changed.push((key.to_vec(), replacement));
        }
        for (key, bytes) in changed {
            table.insert(key.as_slice(), bytes.as_slice())?;
        }
        if last.is_none() {
            return Ok(());
        }
        after = last;
    }
}

fn convert<T: TableSpec>(
    write: &WriteTransaction,
    key: &[u8],
    bytes: &[u8],
) -> Result<Vec<u8>, Error> {
    let record = T::decode(bytes)?;
    let mut value = T::encode(&record)?;
    if coverage::TABLES.contains(&T::NAME) && bytes[0] & 0x7f == crate::usage_cells::CODEC_V2 {
        super::decimal::repairable_row(T::NAME, key, bytes)?;
        value[0] = (value[0] & 0x80) | crate::usage_cells::CODEC_V2;
    } else if T::primary_key(&record) != key {
        return Err(mismatch());
    }
    coverage::store(write, T::NAME, key, Some(&record))?;
    Ok(value)
}

pub(super) fn resume_seal(path: &Path, metadata: &Metadata, storage: &Budget) -> Result<(), Error> {
    let history = backup::path(path);
    let proof = backup::coverage_upgrade_path(&history);
    if !proof.try_exists()?
        || !history.try_exists()?
        || backup::sealed(path, metadata)? == Some(true)
    {
        return Ok(());
    }
    let before = backup::open_copy(&proof)?.begin_read()?;
    let after = backup::open_copy(&history)?.begin_read()?;
    let catalog = native::catalog(DatabaseKind::Core);
    if inspect(&before, catalog)? != *metadata
        || inspect(&after, catalog)? != *metadata
        || !needed(&before)?
        || !coverage::current(&after)?
    {
        return Err(mismatch());
    }
    for name in catalog.names() {
        let from = before.open_table(definition(name))?;
        let to = after.open_table(definition(name))?;
        if name == "storage_metadata" {
            continue;
        }
        let mut source = from.iter()?;
        let mut target = to.iter()?;
        loop {
            match (source.next().transpose()?, target.next().transpose()?) {
                (None, None) => break,
                (Some((key, a)), Some((other, b))) if key.value() == other.value() => {
                    if a.value() != b.value()
                        && !equivalent(name, key.value(), a.value(), b.value(), &after)?
                    {
                        return Err(mismatch());
                    }
                }
                _ => return Err(mismatch()),
            }
        }
    }
    drop(after);
    backup::reseal(path, catalog, metadata, storage)
}

fn equivalent(
    name: &str,
    key: &[u8],
    a: &[u8],
    b: &[u8],
    after: &ReadTransaction,
) -> Result<bool, Error> {
    macro_rules! matches_row {
        ($table:ty) => {{
            let row = <$table>::decode(a)?;
            if let Some(k) = coverage::key(name, key) {
                let found = after
                    .open_table(definition("storage_metadata"))?
                    .get(k.as_slice())?
                    .map(|v| v.value().to_vec());
                if found != coverage::encoded(Some(&row))? {
                    return Ok(false);
                }
            }
            let mut encoded = <$table>::encode(&row)?;
            if coverage::TABLES.contains(&name) && a[0] & 0x7f == crate::usage_cells::CODEC_V2 {
                encoded[0] = (encoded[0] & 0x80) | crate::usage_cells::CODEC_V2;
            }
            encoded == b
        }};
    }
    Ok(match name {
        RequestTable::NAME => matches_row!(RequestTable),
        UsageAnalyticsRequestTable::NAME => matches_row!(UsageAnalyticsRequestTable),
        CellTable::NAME => matches_row!(CellTable),
        LeafTable::NAME => matches_row!(LeafTable),
        SampleTable::NAME => matches_row!(SampleTable),
        UnpricedTable::NAME => matches_row!(UnpricedTable),
        _ => false,
    })
}
