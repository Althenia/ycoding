use super::{definition, mismatch};
use crate::{
    Error, TableSpec,
    resources::{DiagnosticRequest, DiagnosticRequestTable, RequestTable},
    session::{DiagnosticMessage, DiagnosticMessageTable, MessageTable},
};
use redb::{ReadableTable, TableError, WriteTransaction};

pub(super) fn backfill(write: &WriteTransaction) -> Result<(), Error> {
    populate::<MessageTable, DiagnosticMessageTable>(write, DiagnosticMessage::project)?;
    populate::<RequestTable, DiagnosticRequestTable>(write, DiagnosticRequest::project)
}

pub(super) fn verify<T: ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, TableError>,
) -> Result<(), Error> {
    check::<MessageTable, DiagnosticMessageTable, T>(&open, DiagnosticMessage::project)?;
    check::<RequestTable, DiagnosticRequestTable, T>(open, DiagnosticRequest::project)
}

fn names<T: TableSpec>() -> impl Iterator<Item = &'static str> {
    std::iter::once(T::NAME).chain(T::INDEXES.iter().map(|index| index.name))
}

fn populate<S: TableSpec, D: TableSpec>(
    write: &WriteTransaction,
    project: fn(&S::Record) -> D::Record,
) -> Result<(), Error> {
    let mut tables = names::<D>()
        .map(|name| write.open_table(definition(name)))
        .collect::<Result<Vec<_>, _>>()?;
    let source = write.open_table(definition(S::NAME))?;
    for entry in source.iter()? {
        let (key, value) = entry?;
        emit::<S, D>(key.value(), value.value(), project, |index, key, value| {
            if tables[index].insert(key, value)?.is_some() {
                return Err(mismatch());
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn check<S: TableSpec, D: TableSpec, T: ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, TableError>,
    project: fn(&S::Record) -> D::Record,
) -> Result<(), Error> {
    let tables = names::<D>().map(&open).collect::<Result<Vec<_>, _>>()?;
    let mut counts = vec![0u64; tables.len()];
    for entry in open(S::NAME)?.iter()? {
        let (key, value) = entry?;
        emit::<S, D>(key.value(), value.value(), project, |index, key, value| {
            if tables[index]
                .get(key)?
                .is_none_or(|row| row.value() != value)
            {
                return Err(mismatch());
            }
            counts[index] += 1;
            Ok(())
        })?;
    }
    for (table, count) in tables.iter().zip(counts) {
        if table.len()? != count {
            return Err(mismatch());
        }
    }
    Ok(())
}

fn emit<S: TableSpec, D: TableSpec>(
    key: &[u8],
    value: &[u8],
    project: fn(&S::Record) -> D::Record,
    mut visit: impl FnMut(usize, &[u8], &[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let row = project(&S::decode(value)?);
    if D::primary_key(&row) != key {
        return Err(mismatch());
    }
    visit(0, key, &D::encode(&row)?)?;
    for (offset, index) in D::INDEXES.iter().enumerate() {
        if let Some(logical) = D::index_key(index, &row)? {
            visit(
                offset + 1,
                &crate::engine::index_storage_key(index, &logical, key),
                key,
            )?;
        }
    }
    Ok(())
}

fn replay_windows<T: ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, TableError>,
    mut emit: impl FnMut(usize, &[u8], &[u8]) -> Result<(), Error>,
) -> Result<[u64; 3], Error> {
    use crate::session::diagnostics::{
        History, HistoryTable, Skill, SkillTable, Totals, TotalsTable,
    };
    let mut counts = [0; 3];
    let mut totals = None::<Totals>;
    let messages = open(MessageTable::NAME)?;
    let order = open("session_message_session_seq_idx")?;
    if order.len()? != messages.len()? {
        return Err(mismatch());
    }
    for item in order.iter()? {
        let (logical, primary) = item?;
        let row =
            MessageTable::decode(messages.get(primary.value())?.ok_or_else(mismatch)?.value())?;
        if MessageTable::primary_key(&row) != primary.value()
            || crate::tuple_key(&[
                crate::KeyPart::String(&row.session_id),
                crate::KeyPart::I64(row.seq),
            ]) != logical.value()
        {
            return Err(mismatch());
        }
        if let Some(job) = History::project(&row) {
            if totals.as_ref().is_some_and(|t| t.owner != job.owner)
                && let Some(old) = totals.take()
            {
                emit(
                    1,
                    &TotalsTable::primary_key(&old),
                    &TotalsTable::encode(&old)?,
                )?;
                counts[1] += 1;
            }
            totals
                .get_or_insert_with(|| Totals::empty(&job.owner))
                .adjust(&job, 1)?;
            emit(
                0,
                &HistoryTable::primary_key(&job),
                &HistoryTable::encode(&job)?,
            )?;
            counts[0] += 1;
        }
        for skill in Skill::project(&row) {
            emit(
                2,
                &SkillTable::primary_key(&skill),
                &SkillTable::encode(&skill)?,
            )?;
            counts[2] += 1;
        }
    }
    if let Some(old) = totals {
        emit(
            1,
            &TotalsTable::primary_key(&old),
            &TotalsTable::encode(&old)?,
        )?;
        counts[1] += 1;
    }
    Ok(counts)
}

pub(super) fn backfill_windows(write: &WriteTransaction) -> Result<(), Error> {
    let mut tables = crate::session::diagnostics::TABLES
        .iter()
        .map(|table| write.open_table(definition(table.name)))
        .collect::<Result<Vec<_>, _>>()?;
    replay_windows(
        |name| write.open_table(definition(name)),
        |i, key, value| {
            if tables[i].insert(key, value)?.is_some() {
                return Err(mismatch());
            }
            Ok(())
        },
    )?;
    Ok(())
}

pub(super) fn verify_windows<T: ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, TableError>,
) -> Result<(), Error> {
    let tables = crate::session::diagnostics::TABLES
        .iter()
        .map(|table| open(table.name))
        .collect::<Result<Vec<_>, _>>()?;
    let counts = replay_windows(&open, |i, key, value| {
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
