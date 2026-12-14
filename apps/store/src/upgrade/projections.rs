use super::{definition, index_storage_key, mismatch};
use crate::{
    Error, TableSpec,
    model_incident::{
        self, BucketTable, GuidanceRequestTable, POINT_GROUP_INDEX, POINT_MODEL_INDEX, PointTable,
        RollupTable,
    },
    resources::CredentialTable,
    session::{
        MessageTable,
        attachment::ReferenceTable,
        collection::{self, OverflowTable, PageTable},
    },
};
use redb::{ReadableTable, TableError, WriteTransaction};

pub(super) const CAPTURED: &str = "session_message_captured_idx";
const INTEGRATIONS: &str = "credential_integration_created_idx";

pub(super) const V10_TABLES: [&str; 2] = [PageTable::NAME, ReferenceTable::NAME];
pub(super) const V10_INDEXES: [&str; 2] = [CAPTURED, INTEGRATIONS];
pub(super) const V12_ADDED: [&str; 5] = [
    OverflowTable::NAME,
    RollupTable::NAME,
    BucketTable::NAME,
    PointTable::NAME,
    GuidanceRequestTable::NAME,
];
pub(super) const V12_PROJECTIONS: [&str; 9] = [
    PageTable::NAME,
    OverflowTable::NAME,
    ReferenceTable::NAME,
    RollupTable::NAME,
    BucketTable::NAME,
    PointTable::NAME,
    POINT_GROUP_INDEX,
    POINT_MODEL_INDEX,
    GuidanceRequestTable::NAME,
];

fn replay_v10_indexes<T: ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, TableError>,
    mut visit: impl FnMut(usize, &[u8], &[u8]) -> Result<(), Error>,
) -> Result<[u64; 2], Error> {
    let messages = index::<MessageTable, T>(open(MessageTable::NAME)?, CAPTURED, |key, value| {
        visit(0, key, value)
    })?;
    let integrations =
        index::<CredentialTable, T>(open(CredentialTable::NAME)?, INTEGRATIONS, |key, value| {
            visit(1, key, value)
        })?;
    Ok([messages, integrations])
}

fn replay_v12<T: ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, TableError>,
    mut visit: impl FnMut(usize, &[u8], &[u8]) -> Result<(), Error>,
) -> Result<[u64; 9], Error> {
    let (pages, overflows) = collection::replay(&open, |i, key, value| visit(i, key, value))?;
    let attachments = crate::session::attachment::replay(&open, |key, value| visit(2, key, value))?;
    let [rollups, buckets, points, point_group, point_model, guidance] =
        model_incident::replay(&open, |i, key, value| visit(3 + i, key, value))?;
    Ok([
        pages,
        overflows,
        attachments,
        rollups,
        buckets,
        points,
        point_group,
        point_model,
        guidance,
    ])
}

fn index<S: TableSpec, T: ReadableTable<&'static [u8], &'static [u8]>>(
    source: T,
    name: &str,
    mut visit: impl FnMut(&[u8], &[u8]) -> Result<(), Error>,
) -> Result<u64, Error> {
    let index = S::INDEXES
        .iter()
        .find(|i| i.name == name)
        .ok_or(Error::UnregisteredIndex)?;
    let mut count = 0;
    for entry in source.iter()? {
        let (primary, bytes) = entry?;
        let row = S::decode(bytes.value())?;
        if S::primary_key(&row) != primary.value() {
            return Err(mismatch());
        }
        if let Some(logical) = S::index_key(index, &row)? {
            visit(
                &index_storage_key(index, &logical, primary.value()),
                primary.value(),
            )?;
            count += 1;
        }
    }
    Ok(count)
}

fn clear_table(write: &WriteTransaction, name: &'static str) -> Result<(), Error> {
    let mut table = write.open_table(definition(name))?;
    loop {
        let keys: Vec<Vec<u8>> = table
            .iter()?
            .take(256)
            .map(|entry| entry.map(|(key, _)| key.value().to_vec()))
            .collect::<Result<_, _>>()?;
        if keys.is_empty() {
            return Ok(());
        }
        for key in keys {
            table.remove(key.as_slice())?;
        }
    }
}

pub(super) fn backfill_v10_indexes(write: &WriteTransaction) -> Result<(), Error> {
    let open = |name| write.open_table(definition(name));
    let mut tables = V10_INDEXES
        .into_iter()
        .map(open)
        .collect::<Result<Vec<_>, _>>()?;
    replay_v10_indexes(open, |i, key, value| {
        if tables[i].insert(key, value)?.is_some() {
            return Err(mismatch());
        }
        Ok(())
    })?;
    Ok(())
}

pub(super) fn verify_v10_indexes<T: ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, TableError>,
) -> Result<(), Error> {
    let tables = V10_INDEXES
        .into_iter()
        .map(&open)
        .collect::<Result<Vec<_>, _>>()?;
    let counts = replay_v10_indexes(open, |i, key, value| {
        if tables[i].get(key)?.is_none_or(|row| row.value() != value) {
            return Err(mismatch());
        }
        Ok(())
    })?;
    for (table, count) in tables.iter().zip(counts) {
        if table.len()? != count {
            return Err(mismatch());
        }
    }
    Ok(())
}

pub(super) fn backfill_v12(write: &WriteTransaction) -> Result<(), Error> {
    clear_table(write, PageTable::NAME)?;
    clear_table(write, ReferenceTable::NAME)?;
    let open = |name| write.open_table(definition(name));
    let mut tables = V12_PROJECTIONS
        .into_iter()
        .map(open)
        .collect::<Result<Vec<_>, _>>()?;
    replay_v12(open, |i, key, value| {
        if tables[i].insert(key, value)?.is_some() {
            return Err(mismatch());
        }
        Ok(())
    })?;
    Ok(())
}

pub(super) fn verify_v12<T: ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, TableError>,
) -> Result<(), Error> {
    let tables = V12_PROJECTIONS
        .into_iter()
        .map(&open)
        .collect::<Result<Vec<_>, _>>()?;
    let counts = replay_v12(open, |i, key, value| {
        if tables[i].get(key)?.is_none_or(|row| row.value() != value) {
            return Err(mismatch());
        }
        Ok(())
    })?;
    for (table, count) in tables.iter().zip(counts) {
        if table.len()? != count {
            return Err(mismatch());
        }
    }
    Ok(())
}
