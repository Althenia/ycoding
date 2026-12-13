use super::{
    Message, MessageTable, Pending, PendingTable,
    codec::{check, digest, key, table},
};
use crate::{Error, KeyPart, Snapshot, TableSpec, Write, tuple_key};
use std::{any::Any, collections::BTreeSet, ops::Bound};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, prompt::FileAttachment, session_message,
    session_pending,
};

const MESSAGE: i64 = 0;
const PENDING: i64 = 1;
const INVALID: Error = Error::Incompatible("invalid attachment reference");

table!(ReferenceTable, Reference, "session_attachment_reference", {
    owner: LosslessString, hash: LosslessString, kind: i64, position: i64, input: LosslessString
}, r, reference_key(&r.owner, &r.hash, r.kind, r.position), &[], index, {
    let _ = (index, r);
    Err(Error::UnregisteredIndex)
}, check(matches!(r.kind, MESSAGE | PENDING) && digest(&r.hash), "session_attachment_reference_check"), tx, { let _ = tx; });

fn reference_key(
    owner: &LosslessString,
    hash: &LosslessString,
    kind: i64,
    position: i64,
) -> Vec<u8> {
    tuple_key(&[
        KeyPart::String(owner),
        KeyPart::String(hash),
        KeyPart::I64(kind),
        KeyPart::I64(position),
    ])
}

fn references(row: &dyn Any) -> Vec<Reference> {
    let (owner, input, kind, position, ty, data) = if let Some(row) = row.downcast_ref::<Message>()
    {
        (
            &row.session_id,
            &row.id,
            MESSAGE,
            row.seq,
            &row.type_,
            &row.data,
        )
    } else if let Some(row) = row.downcast_ref::<Pending>() {
        (
            &row.session_id,
            &row.id,
            PENDING,
            row.admitted_seq,
            &row.type_,
            &row.data,
        )
    } else {
        return Vec::new();
    };
    if ty.as_str() != Some("user") {
        return Vec::new();
    }
    let JsonValue::Object(data) = data else {
        return Vec::new();
    };
    let Some(JsonValue::Array(files)) = data.get(&"files".into()) else {
        return Vec::new();
    };
    files
        .iter()
        .filter_map(|file| {
            FileAttachment::decode(file)
                .ok()
                .map(|file| file.content.digest.0)
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|hash| Reference {
            owner: owner.clone(),
            hash,
            kind,
            position,
            input: input.clone(),
        })
        .collect()
}

pub(crate) fn changed<T: TableSpec>(
    tx: &mut Write<'_>,
    old: Option<&T::Record>,
    new: Option<&T::Record>,
) -> Result<(), Error>
where
    T::Record: 'static,
{
    if !tx.registered::<ReferenceTable>() {
        return Ok(());
    }
    let before = old.map(|row| references(row)).unwrap_or_default();
    let after = new.map(|row| references(row)).unwrap_or_default();
    if before == after {
        return Ok(());
    }
    for row in before {
        tx.delete::<ReferenceTable>(&ReferenceTable::primary_key(&row))?;
    }
    for row in after {
        ReferenceTable::insert(tx, &row)?;
    }
    Ok(())
}

pub(crate) fn replay<T: redb::ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, redb::TableError>,
    mut emit: impl FnMut(&[u8], &[u8]) -> Result<(), Error>,
) -> Result<u64, Error> {
    let mut count = 0;
    for name in [MessageTable::NAME, PendingTable::NAME] {
        for entry in open(name)?.iter()? {
            let (_, value) = entry?;
            let rows = if name == MessageTable::NAME {
                references(&MessageTable::decode(value.value())?)
            } else {
                references(&PendingTable::decode(value.value())?)
            };
            for row in rows {
                emit(
                    &ReferenceTable::primary_key(&row),
                    &ReferenceTable::encode(&row)?,
                )?;
                count += 1;
            }
        }
    }
    Ok(count)
}

pub fn find(
    snapshot: &Snapshot,
    owner: &LosslessString,
    hash: &LosslessString,
) -> Result<Option<FileAttachment>, Error> {
    let start = reference_key(owner, hash, MESSAGE, i64::MIN);
    let end = reference_key(owner, hash, PENDING, i64::MAX);
    let Some(reference) = snapshot
        .scan::<ReferenceTable>(Bound::Included(&start), Bound::Included(&end), 1)?
        .pop()
    else {
        return Ok(None);
    };
    let id = key(&reference.input);
    let files = if reference.kind == MESSAGE {
        let row = snapshot.get::<MessageTable>(&id)?.ok_or(INVALID)?;
        if row.session_id != *owner || row.seq != reference.position {
            return Err(INVALID);
        }
        let session_message::Info::User(user) = row.info()? else {
            return Err(INVALID);
        };
        user.files
    } else {
        let row = snapshot.get::<PendingTable>(&id)?.ok_or(INVALID)?;
        if row.session_id != *owner || row.admitted_seq != reference.position {
            return Err(INVALID);
        }
        let session_pending::LegacyInfo::User(user) = row.info()? else {
            return Err(INVALID);
        };
        user.data.files
    };
    files
        .into_iter()
        .flatten()
        .find(|file| file.content.digest.0 == *hash)
        .map(Some)
        .ok_or(INVALID)
}
