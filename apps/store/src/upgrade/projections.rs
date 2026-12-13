use super::{definition, index_storage_key, mismatch};
use crate::{
    Error, TableSpec,
    resources::CredentialTable,
    session::{
        MessageTable,
        collection::{self, PageTable},
    },
};
use redb::{ReadableTable, TableError, WriteTransaction};

const CAPTURED: &str = "session_message_captured_idx";
const INTEGRATIONS: &str = "credential_integration_created_idx";
pub(super) const ADDED: [&str; 4] = [
    PageTable::NAME,
    CAPTURED,
    INTEGRATIONS,
    crate::session::attachment::ReferenceTable::NAME,
];

fn replay<T: ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, TableError>,
    mut visit: impl FnMut(usize, &[u8], &[u8]) -> Result<(), Error>,
) -> Result<[u64; 4], Error> {
    let pages = collection::replay(&open, |key, value| visit(0, key, value))?;
    let messages = index::<MessageTable, T>(open(MessageTable::NAME)?, CAPTURED, |key, value| {
        visit(1, key, value)
    })?;
    let integrations =
        index::<CredentialTable, T>(open(CredentialTable::NAME)?, INTEGRATIONS, |key, value| {
            visit(2, key, value)
        })?;
    let attachments = crate::session::attachment::replay(&open, |key, value| visit(3, key, value))?;
    Ok([pages, messages, integrations, attachments])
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

pub(super) fn backfill(write: &WriteTransaction) -> Result<(), Error> {
    let open = |name| write.open_table(definition(name));
    let mut tables = ADDED.into_iter().map(open).collect::<Result<Vec<_>, _>>()?;
    replay(open, |i, key, value| {
        if tables[i].insert(key, value)?.is_some() {
            return Err(mismatch());
        }
        Ok(())
    })?;
    Ok(())
}

pub(super) fn verify<T: ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, TableError>,
) -> Result<(), Error> {
    let tables = ADDED
        .into_iter()
        .map(&open)
        .collect::<Result<Vec<_>, _>>()?;
    let counts = replay(open, |i, key, value| {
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
