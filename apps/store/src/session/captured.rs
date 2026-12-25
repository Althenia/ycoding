use super::{Document, Message, MessageTable, Sequence, SequenceTable, Session, SessionTable};
use crate::{
    Client, Error, KeyPart, Snapshot, TableSpec, Write,
    resources::{Kv, KvTable},
    tuple_key,
};
use std::{any::Any, ops::Bound};
use ycoding_schema::{JsonValue, LosslessString, ObjectEncoder};

const WRITES: &str = "captured_write\0";
const PROOF: &str = "captured_proof\0";

pub fn unstored_write(row: &Message) -> bool {
    let JsonValue::Object(data) = &row.data else {
        return false;
    };
    let Some(JsonValue::Array(parts)) = data.get(&"content".into()) else {
        return false;
    };
    row.type_.as_str() == Some("assistant")
        && !row.captured_input()
        && parts.iter().any(|part| {
            let JsonValue::Object(part) = part else {
                return false;
            };
            let is = |field: &str, expected: &str| matches!(part.get(&field.into()), Some(JsonValue::String(value)) if value.as_str() == Some(expected));
            is("type", "tool") && is("name", "write")
        })
}

fn name(prefix: &str, session: &LosslessString, suffix: &str) -> LosslessString {
    LosslessString::from_utf16(
        prefix
            .encode_utf16()
            .chain(session.code_units())
            .chain([0])
            .chain(suffix.encode_utf16())
            .collect(),
    )
}

fn stored(name: &LosslessString) -> Vec<u8> {
    tuple_key(&[KeyPart::String(name)])
}

fn write_name(session: &LosslessString, seq: i64) -> LosslessString {
    name(WRITES, session, &format!("{:016x}", seq as u64))
}

fn write_bounds(session: &LosslessString) -> (Vec<u8>, Vec<u8>) {
    let mut lower = stored(&name(WRITES, session, ""));
    lower.truncate(lower.len() - 2);
    let mut upper = lower.clone();
    upper.push(1);
    (lower, upper)
}

fn record(name: LosslessString, value: JsonValue) -> Result<Kv, Error> {
    Ok(Kv {
        key: name,
        value: Document::new(value)?,
        time_created: 0,
        time_updated: 0,
    })
}

fn proof(session: &LosslessString, sequence: i64, created: i64) -> Result<Kv, Error> {
    record(
        name(PROOF, session, ""),
        ObjectEncoder::new()
            .field("sequence", &JsonValue::Number(sequence as f64))
            .field("created", &JsonValue::Number(created as f64))
            .finish(),
    )
}

fn number(row: &Kv, field: &str) -> Option<i64> {
    let JsonValue::Object(value) = row.value.value() else {
        return None;
    };
    match value.get(&field.into()) {
        Some(JsonValue::Number(number)) => Some(*number as i64),
        _ => None,
    }
}

pub(crate) fn changed<T: TableSpec>(
    tx: &mut Write<'_>,
    old: Option<&T::Record>,
    new: Option<&T::Record>,
) -> Result<(), Error>
where
    T::Record: 'static,
{
    fn cast<R: 'static, S: 'static>(row: Option<&S>) -> Option<&R> {
        row.and_then(|row| (row as &dyn Any).downcast_ref())
    }
    if !tx.registered::<KvTable>() {
        return Ok(());
    }
    if T::NAME == MessageTable::NAME {
        message(tx, cast(old), cast(new))
    } else if T::NAME == SequenceTable::NAME {
        sequence(tx, cast(old), cast(new))
    } else if T::NAME == SessionTable::NAME {
        session(tx, cast(old), cast(new))
    } else {
        Ok(())
    }
}

fn message(tx: &mut Write<'_>, old: Option<&Message>, new: Option<&Message>) -> Result<(), Error> {
    let place = |row: &Message| (write_name(&row.session_id, row.seq), row.seq);
    let before = old.filter(|row| unstored_write(row)).map(place);
    let after = new.filter(|row| unstored_write(row)).map(place);
    if before == after {
        return Ok(());
    }
    if let Some((name, _)) = before {
        tx.delete::<KvTable>(&stored(&name))?;
    }
    if let Some((name, seq)) = after {
        let value = ObjectEncoder::new()
            .field("sequence", &JsonValue::Number(seq as f64))
            .finish();
        KvTable::put(tx, &record(name, value)?)?;
    }
    Ok(())
}

fn sequence(
    tx: &mut Write<'_>,
    old: Option<&Sequence>,
    new: Option<&Sequence>,
) -> Result<(), Error> {
    let Some(row) = new.or(old) else {
        return Ok(());
    };
    let session = &row.aggregate_id;
    let key = stored(&name(PROOF, session, ""));
    let Some(current) = tx.get::<KvTable>(&key)? else {
        return Ok(());
    };
    let Some(new) = new else {
        tx.delete::<KvTable>(&key)?;
        return Ok(());
    };
    let proven = number(&current, "sequence");
    if proven == Some(old.map_or(-1, |row| row.seq))
        && proven != Some(new.seq)
        && let Some(created) = number(&current, "created")
    {
        KvTable::put(tx, &proof(session, new.seq, created)?)?;
    }
    Ok(())
}

fn session(tx: &mut Write<'_>, old: Option<&Session>, new: Option<&Session>) -> Result<(), Error> {
    match (old, new) {
        (None, Some(new)) => {
            let latest = tx
                .get::<SequenceTable>(&stored(&new.id))?
                .map_or(-1, |row| row.seq);
            KvTable::put(tx, &proof(&new.id, latest, new.time_created)?)
        }
        (Some(old), None) => tx
            .delete::<KvTable>(&stored(&name(PROOF, &old.id, "")))
            .map(drop),
        _ => Ok(()),
    }
}

pub(crate) fn purge(tx: &mut Write<'_>, session: &LosslessString) -> Result<bool, Error> {
    Ok(
        crate::resources::purge_kv_prefix(tx, &name(WRITES, session, ""))?
            && crate::resources::purge_kv_prefix(tx, &name(PROOF, session, ""))?,
    )
}

pub fn orphans(snapshot: &Snapshot, limit: usize) -> Result<Vec<LosslessString>, Error> {
    let mut found = Vec::new();
    for kind in [WRITES, PROOF] {
        let skipped = kind.encode_utf16().count();
        let mut lower = stored(&kind.into());
        while found.len() < limit
            && let Some(row) = snapshot
                .scan::<KvTable>(Bound::Included(&lower), Bound::Unbounded, 1)?
                .pop()
                .filter(|row| row.key.code_units().take(skipped).eq(kind.encode_utf16()))
        {
            let session = LosslessString::from_utf16(
                row.key
                    .code_units()
                    .skip(skipped)
                    .take_while(|unit| *unit != 0)
                    .collect(),
            );
            lower = stored(&name(kind, &session, "\u{ffff}"));
            if snapshot.get::<SessionTable>(&stored(&session))?.is_none()
                && !found.contains(&session)
            {
                found.push(session);
            }
        }
    }
    Ok(found)
}

pub fn writes(
    snapshot: &Snapshot,
    session: &LosslessString,
    after: Option<i64>,
    limit: usize,
) -> Result<Vec<i64>, Error> {
    let (lower, upper) = write_bounds(session);
    let after = after.map(|seq| stored(&write_name(session, seq)));
    Ok(snapshot
        .scan::<KvTable>(
            after
                .as_deref()
                .map_or(Bound::Included(lower.as_slice()), Bound::Excluded),
            Bound::Excluded(&upper),
            limit,
        )?
        .iter()
        .filter_map(|row| number(row, "sequence"))
        .collect())
}

#[derive(Clone, Debug)]
pub struct Unproven {
    session: LosslessString,
    sequence: i64,
    created: i64,
}

pub fn unproven(
    snapshot: &Snapshot,
    session: &LosslessString,
    created: i64,
) -> Result<Option<Unproven>, Error> {
    let sequence = super::latest_sequence(snapshot, session)?;
    let proven = snapshot
        .get::<KvTable>(&stored(&name(PROOF, session, "")))?
        .is_some_and(|row| {
            number(&row, "sequence") == Some(sequence) && number(&row, "created") == Some(created)
        });
    Ok((!proven).then(|| Unproven {
        session: session.clone(),
        sequence,
        created,
    }))
}

impl Unproven {
    fn unchanged(&self, tx: &mut Write<'_>) -> Result<bool, Error> {
        let key = stored(&self.session);
        let sequence = tx.get::<SequenceTable>(&key)?.map_or(-1, |row| row.seq);
        Ok(sequence == self.sequence
            && tx
                .get::<SessionTable>(&key)?
                .is_some_and(|row| row.time_created == self.created))
    }

    pub fn record(&self, client: &Client, sequences: &[i64]) -> Result<bool, Error> {
        let owner = self.clone();
        let sequences = sequences.to_vec();
        client
            .submit(move |tx| {
                if !owner.unchanged(tx)? {
                    return Ok(false);
                }
                for seq in sequences {
                    let value = ObjectEncoder::new()
                        .field("sequence", &JsonValue::Number(seq as f64))
                        .finish();
                    KvTable::put(tx, &record(write_name(&owner.session, seq), value)?)?;
                }
                Ok(true)
            })?
            .wait()
    }

    pub fn prove(&self, client: &Client) -> Result<bool, Error> {
        let owner = self.clone();
        client
            .submit(move |tx| {
                if !owner.unchanged(tx)? {
                    return Ok(false);
                }
                KvTable::put(tx, &proof(&owner.session, owner.sequence, owner.created)?)?;
                Ok(true)
            })?
            .wait()
    }
}
