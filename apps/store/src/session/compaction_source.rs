use super::{Document, Job, JobTable, codec::key};
use crate::{
    Error, IndexOrder, IndexQuery, KeyPart, TableSpec, Write,
    resources::{Kv, KvTable, remove_kv, set_kv},
    tuple_key,
};
use std::ops::Bound;
use ycoding_schema::{JsonValue, LosslessString, stringify_json};

pub fn source_key(session: &LosslessString) -> LosslessString {
    format!(
        "compaction-source:{}",
        stringify_json(&JsonValue::String(session.clone()))
    )
    .into()
}

pub fn watch_source(
    tx: &mut Write<'_>,
    session: &LosslessString,
    token: &LosslessString,
    through: i64,
    now: i64,
) -> Result<(), Error> {
    set_kv(
        tx,
        &source_key(session),
        &Document::new(JsonValue::Array(vec![
            JsonValue::String(token.clone()),
            JsonValue::Number(through as f64),
        ]))?,
        now,
    )
}

pub fn source_changed(
    tx: &mut Write<'_>,
    session: &LosslessString,
    from: i64,
) -> Result<(), Error> {
    let name = source_key(session);
    let watched = tx
        .get::<KvTable>(&key(&name))?
        .is_some_and(|row| watched(&row).is_none_or(|(_, through)| from <= through));
    if watched {
        remove_kv(tx, &name)?;
    }
    Ok(())
}

pub fn remove_source(tx: &mut Write<'_>, session: &LosslessString) -> Result<bool, Error> {
    remove_kv(tx, &source_key(session))
}

pub fn source_holds(row: Option<Kv>, token: &LosslessString) -> bool {
    row.as_ref()
        .and_then(watched)
        .is_some_and(|(current, _)| current == token)
}

fn watched(row: &Kv) -> Option<(&LosslessString, i64)> {
    let JsonValue::Array(parts) = row.value.value() else {
        return None;
    };
    match parts.as_slice() {
        [JsonValue::String(token), JsonValue::Number(through)] => Some((token, *through as i64)),
        _ => None,
    }
}

pub fn running_key(session: &LosslessString) -> LosslessString {
    format!(
        "compaction-running:{}",
        stringify_json(&JsonValue::String(session.clone()))
    )
    .into()
}

pub fn point_running(tx: &mut Write<'_>, job: &Job, now: i64) -> Result<(), Error> {
    set_kv(
        tx,
        &running_key(&job.session_id),
        &Document::new(JsonValue::String(job.id.clone()))?,
        now,
    )
}

pub fn clear_running(tx: &mut Write<'_>, session: &LosslessString) -> Result<bool, Error> {
    remove_kv(tx, &running_key(session))
}

fn pointed_job(tx: &mut Write<'_>, session: &LosslessString) -> Result<Option<Job>, Error> {
    let Some(pointer) = tx.get::<KvTable>(&key(&running_key(session)))? else {
        return Ok(None);
    };
    let JsonValue::String(id) = pointer.value.value() else {
        return Ok(None);
    };
    Ok(tx
        .get_each::<JobTable>(&key(id))?
        .and_then(Result::ok)
        .filter(|job| job.session_id == *session && job.status.as_str() == Some("running")))
}

pub fn running_job(tx: &mut Write<'_>, session: &LosslessString) -> Result<Option<Job>, Error> {
    Ok(pointed_job(tx, session)?.filter(|job| job.legacy_input_id.is_none()))
}

pub(super) fn delete_running(tx: &mut Write<'_>, session: &LosslessString) -> Result<(), Error> {
    let running = tuple_key(&[KeyPart::String(&"running".into())]);
    let mut after = None;
    loop {
        let rows = tx.index_range::<JobTable>(
            "session_compaction_job_recovery_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&running),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        let Some(last) = rows.last() else {
            break;
        };
        after = Some(last.cursor.clone());
        for row in rows.iter().filter(|row| row.record.session_id == *session) {
            tx.delete::<JobTable>(&JobTable::primary_key(&row.record))?;
        }
    }
    clear_running(tx, session)?;
    Ok(())
}
