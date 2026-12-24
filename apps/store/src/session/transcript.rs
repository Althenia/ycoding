use super::{
    DiagnosticMessage, DiagnosticMessageTable, Document, Job, Message, MessageTable,
    TranscriptBody, TranscriptBodyTable, TranscriptCheckpoint, TranscriptCheckpointTable,
    TranscriptRetirementTable, TranscriptRow, TranscriptRowTable, transcript_row_key,
};
use crate::{Error, IndexOrder, IndexQuery, KeyPart, TableSpec, Write, digest::Digest, tuple_key};
use std::{any::Any, ops::Bound};
use ycoding_schema::{DomainEncode, JsonValue, LosslessString, stringify_json};

pub const MESSAGE: i64 = 0;
pub const NOTICE: i64 = 1;
pub const CHECKPOINT: i64 = 2;

pub fn revision(bytes: &[u8]) -> LosslessString {
    let mut digest = Digest::new();
    digest.update(bytes);
    digest.finish().into()
}

pub(crate) fn message(row: &Message, stored: &[u8]) -> (TranscriptRow, TranscriptBody) {
    let started = std::time::Instant::now();
    let legacy_floor = matches!(&row.data, JsonValue::Object(data)
        if row.type_.as_str() == Some("compaction")
            && matches!(data.get(&"status".into()), Some(JsonValue::String(status)) if status.as_str() == Some("completed"))
            && matches!(data.get(&"reason".into()), Some(JsonValue::String(_)))
            && matches!(data.get(&"summary".into()), Some(JsonValue::String(_))));
    use ycoding_schema::session_message::{Compaction, Info};
    let info = row.info().ok();
    let completed = matches!(
        &info,
        Some(Info::Compaction(
            Compaction::Completed(_) | Compaction::CompletedV1(_)
        ))
    );
    let measured = match &info {
        Some(Info::Assistant(message)) if message.tokens.is_some() => {
            Some(Document::from_domain(&message.model).expect("decoded model encodes"))
        }
        _ => None,
    };
    let data = info.map(|info| info.encode());
    let encoded = data.as_ref().map(stringify_json);
    let display = encoded.as_ref().map_or(stored, |value| value.as_bytes());
    let result = (
        TranscriptRow {
            session_id: row.session_id.clone(),
            kind: MESSAGE,
            seq: row.seq,
            id: row.id.clone(),
            revision: revision(display),
            bytes: display.len() as i64,
            legacy_floor: i64::from(legacy_floor),
            completed: i64::from(completed),
            measured,
        },
        TranscriptBody {
            session_id: row.session_id.clone(),
            kind: MESSAGE,
            seq: row.seq,
            data,
        },
    );
    crate::analytics::operations::record(
        crate::analytics::operations::Metric::TranscriptPrepareMicros,
        started.elapsed().as_micros().try_into().unwrap_or(u64::MAX),
        crate::analytics::operations::Outcome::Ok,
    );
    result
}

pub(crate) fn message_changed<T: TableSpec>(
    tx: &mut Write<'_>,
    old: Option<&T::Record>,
    new: Option<(&T::Record, &[u8])>,
) -> Result<(), Error>
where
    T::Record: 'static,
{
    let old = old.and_then(|row| (row as &dyn Any).downcast_ref::<Message>());
    let new = new.and_then(|(row, stored)| {
        (row as &dyn Any)
            .downcast_ref::<Message>()
            .map(|row| (row, stored))
    });
    let shortened = new.and_then(|(row, _)| super::shorten::oversized_message(row));
    let new = new.map(|(row, stored)| (shortened.as_ref().unwrap_or(row), stored));
    if tx.registered::<super::diagnostics::HistoryTable>() {
        super::diagnostics::changed(tx, old, new.map(|(row, _)| row))?;
    }
    if tx.registered::<DiagnosticMessageTable>() {
        if let Some((row, _)) = new {
            let projection = DiagnosticMessage::project(row);
            if projection.skill_status != 0
                || old.is_none_or(|old| DiagnosticMessage::project(old) != projection)
            {
                DiagnosticMessageTable::put(tx, &projection)?;
            }
        } else if let Some(old) = old {
            tx.delete::<DiagnosticMessageTable>(&MessageTable::primary_key(old))?;
        }
    }
    if !tx.registered::<TranscriptRowTable>() {
        return Ok(());
    }
    if let Some(old) = old
        && new.is_none_or(|(new, _)| (new.seq, &new.session_id) != (old.seq, &old.session_id))
    {
        let key = transcript_row_key(&old.session_id, MESSAGE, old.seq);
        tx.delete::<TranscriptRowTable>(&key)?;
        tx.delete::<TranscriptBodyTable>(&key)?;
        if new.is_some()
            && let Some(checkpoint) =
                tx.get::<TranscriptCheckpointTable>(&super::codec::key(&old.session_id))?
            && old.id == checkpoint.boundary_id
        {
            restore_checkpoint(tx, &checkpoint)?;
        }
    }
    if let Some((row, stored)) = new {
        let projection_key = super::codec::key(&row.session_id);
        let checkpoint = tx.get::<TranscriptCheckpointTable>(&projection_key)?;
        if let Some(checkpoint) = checkpoint.filter(|checkpoint| row.seq <= checkpoint.seq) {
            if row.id != checkpoint.boundary_id {
                return Ok(());
            }
            if checkpoint.boundary_source.as_ref() == Some(&source_revision(row)) {
                return Ok(());
            }
            return restore_checkpoint(tx, &checkpoint);
        }
        let (row, body) = message(row, stored);
        put(tx, &row, &body)?;
    }
    Ok(())
}

pub fn source_revision(row: &Message) -> LosslessString {
    revision(stringify_json(&row.data).as_bytes())
}

pub fn prepare_existing_message(tx: &mut Write<'_>, row: &Message) -> Result<(), Error> {
    let encoded = MessageTable::encode(row)?;
    let (row, body) = message(row, &encoded);
    put(tx, &row, &body)
}

pub fn put_display(
    tx: &mut Write<'_>,
    session: &LosslessString,
    kind: i64,
    seq: i64,
    info: &ycoding_schema::session_message::Info,
) -> Result<TranscriptRow, Error> {
    let data = info.encode();
    let display = stringify_json(&data);
    let row = TranscriptRow {
        session_id: session.clone(),
        kind,
        seq,
        id: info.id().as_lossless().clone(),
        revision: revision(display.as_bytes()),
        bytes: display.len() as i64,
        legacy_floor: 0,
        completed: 0,
        measured: None,
    };
    put(
        tx,
        &row,
        &TranscriptBody {
            session_id: session.clone(),
            kind,
            seq,
            data: Some(data),
        },
    )?;
    Ok(row)
}

pub fn put(tx: &mut Write<'_>, row: &TranscriptRow, body: &TranscriptBody) -> Result<(), Error> {
    let key = TranscriptRowTable::primary_key(row);
    if tx.get::<TranscriptRowTable>(&key)?.as_ref() != Some(row) {
        TranscriptRowTable::put(tx, row)?;
        TranscriptBodyTable::put(tx, body)?;
    }
    Ok(())
}

pub fn delete_display(
    tx: &mut Write<'_>,
    session: &LosslessString,
    kind: i64,
    seq: i64,
) -> Result<(), Error> {
    let key = transcript_row_key(session, kind, seq);
    tx.delete::<TranscriptRowTable>(&key)?;
    tx.delete::<TranscriptBodyTable>(&key)?;
    Ok(())
}

pub(crate) fn job_changed<T: TableSpec>(
    tx: &mut Write<'_>,
    record: &T::Record,
    deleted: bool,
) -> Result<(), Error>
where
    T::Record: 'static,
{
    if !tx.registered::<TranscriptCheckpointTable>() {
        return Ok(());
    }
    let Some(job) = (record as &dyn Any).downcast_ref::<Job>() else {
        return Ok(());
    };
    let Some(checkpoint) = tx
        .get::<TranscriptCheckpointTable>(&super::codec::key(&job.session_id))?
        .filter(|row| row.job_id == job.id)
    else {
        return Ok(());
    };
    if deleted
        || job.status.as_str() != Some("ended")
        || job.time_ended.is_none()
        || job.manifest_digest.as_ref() != Some(&checkpoint.manifest_digest)
    {
        restore_checkpoint(tx, &checkpoint)?;
    }
    Ok(())
}

pub fn restore_checkpoint(
    tx: &mut Write<'_>,
    checkpoint: &TranscriptCheckpoint,
) -> Result<(), Error> {
    let session = &checkpoint.session_id;
    let prefix = super::codec::key(session);
    let upper = tuple_key(&[KeyPart::String(session), KeyPart::I64(checkpoint.seq)]);
    let mut after = None;
    loop {
        let rows = tx.index_range::<MessageTable>(
            "session_message_session_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Included(&upper),
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 32,
            },
        )?;
        let Some(last) = rows.last() else {
            break;
        };
        after = Some(last.cursor.clone());
        for row in rows {
            prepare_existing_message(tx, &row.record)?;
        }
    }
    delete_display(tx, session, CHECKPOINT, checkpoint.seq)?;
    tx.delete::<TranscriptCheckpointTable>(&prefix)?;
    tx.delete::<TranscriptRetirementTable>(&prefix)?;
    Ok(())
}
