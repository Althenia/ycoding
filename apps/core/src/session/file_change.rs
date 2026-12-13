use super::{key, projector::record_error, store::Service};
use std::{cmp::Ordering, ops::Bound};
use ycoding_schema::{LosslessString, ObjectDecoder, schema::NonNegativeInt, session};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, TableSpec, Write,
    session::{Event, FileChange, FileChangeTable, SessionTable, TaskTable},
    tuple_key,
};

impl Service {
    pub fn file_changes(&self, id: &session::Id) -> Result<Vec<FileChange>, Error> {
        let snapshot = self.client.snapshot()?;
        snapshot
            .get::<SessionTable>(&key(id.as_lossless()))?
            .ok_or(Error::Domain {
                kind: "not_found",
                message: "Session not found",
            })?;
        let mut changes = Vec::new();
        let mut collect = |owner: &LosslessString| -> Result<(), Error> {
            let prefix = key(owner);
            let upper = super::usage_read::upper(&prefix);
            let mut after = None;
            loop {
                let page = snapshot.scan::<FileChangeTable>(
                    after
                        .as_deref()
                        .map_or(Bound::Included(prefix.as_slice()), Bound::Excluded),
                    Bound::Excluded(&upper),
                    128,
                )?;
                let done = page.len() < 128;
                after = page.last().map(FileChangeTable::primary_key);
                changes.extend(page);
                if done {
                    return Ok(());
                }
            }
        };
        collect(id.as_lossless())?;
        let prefix = tuple_key(&[
            KeyPart::String(id.as_lossless()),
            KeyPart::String(&"completed".into()),
        ]);
        let mut after = None;
        loop {
            let page = snapshot.index_range::<TaskTable>(
                "session_task_parent_state_updated_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: after.as_ref(),
                    limit: 128,
                },
            )?;
            after = page.last().map(|entry| entry.cursor.clone());
            for entry in &page {
                collect(&entry.record.session_id)?;
            }
            if page.len() < 128 {
                break;
            }
        }
        changes.sort_by(|left, right| {
            text_order(&left.path, &right.path)
                .then_with(|| text_order(&left.session_id, &right.session_id))
        });
        Ok(changes)
    }
}

fn text_order(left: &LosslessString, right: &LosslessString) -> Ordering {
    char::decode_utf16(left.code_units())
        .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER))
        .cmp(
            char::decode_utf16(right.code_units())
                .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER)),
        )
}

pub(crate) fn apply(
    tx: &mut Write<'_>,
    event: &Event,
    object: &ObjectDecoder<'_>,
) -> Result<(), Error> {
    let change = object
        .field::<ycoding_schema::JsonValue>("change")
        .map_err(record_error)?;
    let path = ycoding_schema::JsonPath::default();
    let change = ObjectDecoder::new(&change, &path).map_err(record_error)?;
    let path: LosslessString = change.field("path").map_err(record_error)?;
    let previous = tx.get::<FileChangeTable>(&tuple_key(&[
        KeyPart::String(&event.aggregate_id),
        KeyPart::String(&path),
    ]))?;
    FileChangeTable::put(
        tx,
        &FileChange {
            session_id: event.aggregate_id.clone(),
            path,
            patch: change.field("patch").map_err(record_error)?,
            additions: previous.as_ref().map_or(0, |row| row.additions)
                + change
                    .field::<NonNegativeInt>("additions")
                    .map_err(record_error)?
                    .get(),
            deletions: previous.as_ref().map_or(0, |row| row.deletions)
                + change
                    .field::<NonNegativeInt>("deletions")
                    .map_err(record_error)?
                    .get(),
            latest_seq: event.seq,
        },
    )
}
