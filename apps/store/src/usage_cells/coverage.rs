use super::{
    CODEC_V2, CODEC_V3, Cell, CellTable, Leaf, LeafTable, Sample, SampleTable, Unpriced,
    UnpricedTable,
};
use crate::{
    Decimal, Error, TableSpec, catalog::definition, digest::Digest, session::codec::Field,
};
use redb::{ReadTransaction, ReadableTable, WriteTransaction};
use std::any::Any;
use ycoding_schema::LosslessString;

pub(crate) const TABLES: [&str; 4] = [
    CellTable::NAME,
    LeafTable::NAME,
    SampleTable::NAME,
    UnpricedTable::NAME,
];
const MARKER: &[u8] = b"usage_coverage_v1";
const CONVERTED: &[u8] = &[1];
const ALIGNED: &[u8] = &[2];
const POSITION: &[u8] = b"usage_coverage_position_v1";
const MEASURED_POSITION: &[u8] = b"usage_measurement_position_v2";

pub(crate) fn current(read: &ReadTransaction) -> Result<bool, Error> {
    Ok(read
        .open_table(definition("storage_metadata"))?
        .get(MARKER)?
        .is_some_and(|value| value.value() == CONVERTED || value.value() == ALIGNED))
}

pub(crate) fn mark_converted(write: &WriteTransaction) -> Result<(), Error> {
    write
        .open_table(definition("storage_metadata"))?
        .insert(MARKER, CONVERTED)?;
    Ok(())
}

pub(crate) fn checkpoint(write: &WriteTransaction, cursor: &[u8]) -> Result<(), Error> {
    let mut table = write.open_table(definition("storage_metadata"))?;
    table.insert(POSITION, cursor)?;
    table.insert(MEASURED_POSITION, cursor)?;
    if table
        .get(MARKER)?
        .is_none_or(|value| value.value() != ALIGNED)
    {
        table.insert(MARKER, ALIGNED)?;
    }
    Ok(())
}

pub(super) fn foreign_projection(read: &ReadTransaction) -> Result<bool, Error> {
    let metadata = read.open_table(definition("storage_metadata"))?;
    if metadata
        .get(MARKER)?
        .is_some_and(|value| value.value() == CONVERTED)
    {
        return Ok(true);
    }
    let Some(saved) = metadata.get(POSITION)? else {
        return Ok(false);
    };
    if metadata
        .get(MEASURED_POSITION)?
        .is_some_and(|measured| measured.value() != saved.value())
    {
        return Ok(true);
    }
    let cursor = read.open_table(definition(crate::analytics::facts::CursorTable::NAME))?;
    let key = crate::tuple_key(&[crate::KeyPart::String(&super::CONSUMER.into())]);
    Ok(cursor
        .get(key.as_slice())?
        .is_some_and(|row| row.value() != saved.value()))
}

pub(crate) fn has_entries(read: &ReadTransaction) -> Result<bool, Error> {
    let lower = [0, 1];
    let upper = [0, TABLES.len() as u8 + 1];
    Ok(read
        .open_table(definition("storage_metadata"))?
        .range(lower.as_slice()..upper.as_slice())?
        .next()
        .transpose()?
        .is_some())
}

pub(crate) fn key(name: &str, primary: &[u8]) -> Option<[u8; 34]> {
    let slot = TABLES.iter().position(|table| *table == name)?;
    let mut key = [0; 34];
    key[1] = slot as u8 + 1;
    key[2..].copy_from_slice(&Digest::of(primary));
    Some(key)
}

fn cell(record: &dyn Any) -> Option<&Cell> {
    record
        .downcast_ref::<Cell>()
        .or_else(|| record.downcast_ref::<Leaf>().map(|row| &row.contribution))
        .or_else(|| record.downcast_ref::<Sample>().map(|row| &row.cell))
        .or_else(|| record.downcast_ref::<Unpriced>().map(|row| &row.cell))
}

pub(crate) fn encoded(record: Option<&dyn Any>) -> Result<Option<Vec<u8>>, Error> {
    if let Some(cell) = record.and_then(cell)
        && (cell.counts[18] != 0
            || cell.counts[19] != 0
            || !cell.amounts[11].is_zero()
            || cell.partial_cost_requests != 0)
    {
        let mut bytes = Vec::new();
        cell.counts[18].encode(&mut bytes)?;
        cell.counts[19].encode(&mut bytes)?;
        cell.amounts[11].encode(&mut bytes)?;
        if cell.partial_cost_requests != 0 {
            cell.partial_cost_requests.encode(&mut bytes)?;
        }
        return Ok(Some(bytes));
    }
    Ok(None)
}

pub(crate) fn store(
    write: &WriteTransaction,
    name: &str,
    primary: &[u8],
    record: Option<&dyn Any>,
) -> Result<(), Error> {
    let Some(key) = key(name, primary) else {
        return Ok(());
    };
    let mut table = write.open_table(definition("storage_metadata"))?;
    if let Some(bytes) = encoded(record)? {
        table.insert(key.as_slice(), bytes.as_slice())?;
    } else {
        table.remove(key.as_slice())?;
    }
    Ok(())
}

pub(crate) fn expanded(name: &str, bytes: &[u8]) -> Result<bool, Error> {
    let (version, body) =
        crate::compression::decode_framed_bounded(bytes, crate::analytics::ROW_BYTES as u64)?;
    if !matches!(version, CODEC_V2 | CODEC_V3) {
        return Ok(false);
    }
    let mut input = body.as_ref();
    if name == LeafTable::NAME {
        LosslessString::decode(&mut input)?;
        LosslessString::decode(&mut input)?;
        i64::decode(&mut input)?;
    }
    let cell = Cell::decode_stored(&mut input)?;
    Ok(cell.counts.len() > 18 || cell.amounts.len() > 11)
}

pub(crate) fn has_expanded(read: &ReadTransaction) -> Result<bool, Error> {
    for name in TABLES {
        for row in read.open_table(definition(name))?.iter()? {
            if expanded(name, row?.1.value())? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) fn restore<T: TableSpec>(
    record: &mut T::Record,
    get: impl FnOnce(&[u8]) -> Result<Option<Vec<u8>>, Error>,
) -> Result<(), Error> {
    if !TABLES.contains(&T::NAME) {
        return Ok(());
    }
    let Some(key) = key(T::NAME, &T::primary_key(record)) else {
        return Ok(());
    };
    let record = record as &mut dyn Any;
    let cell = if let Some(row) = record.downcast_mut::<Cell>() {
        row
    } else if let Some(row) = record.downcast_mut::<Leaf>() {
        &mut row.contribution
    } else if let Some(row) = record.downcast_mut::<Sample>() {
        &mut row.cell
    } else if let Some(row) = record.downcast_mut::<Unpriced>() {
        &mut row.cell
    } else {
        return Ok(());
    };
    if let Some(bytes) = get(&key)? {
        let mut input = bytes.as_slice();
        cell.counts[18] = i64::decode(&mut input)?;
        cell.counts[19] = i64::decode(&mut input)?;
        cell.amounts[11] = Decimal::decode(&mut input)?;
        if !input.is_empty() {
            cell.partial_cost_requests = i64::decode(&mut input)?;
            if cell.partial_cost_requests <= 0 {
                return Err(Error::Incompatible("invalid partial price coverage"));
            }
        }
        if !input.is_empty() {
            return Err(Error::Incompatible("invalid Usage coverage"));
        }
        cell.check()?;
    }
    Ok(())
}
