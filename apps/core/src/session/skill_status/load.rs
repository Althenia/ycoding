use super::status::{finish, fold};
use crate::session::{context_manifest, key, store::Service};
use std::ops::Bound;
use ycoding_schema::{instruction, session, session_message, session_skill_status::Info};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Snapshot,
    session::{DiagnosticMessageTable, ManifestTable, MessageTable, RevisionTable},
    tuple_key,
};

const PAGE: usize = 128;

impl Service {
    /// Folds skill status from only the rows that can change it, decoding no unrelated payload.
    pub fn skills(
        &self,
        id: &session::Id,
        instruction_keys: &[instruction::Key],
    ) -> Result<Vec<Info>, Error> {
        let snapshot = self.client.snapshot()?;
        let mut relevant = Vec::new();
        let prefix = key(id.as_lossless());
        let mut after = None;
        loop {
            let rows = snapshot.index_range::<DiagnosticMessageTable>(
                "session_diagnostic_message_skill_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: after.as_ref(),
                    limit: PAGE,
                },
            )?;
            let done = rows.len() < PAGE;
            after = rows.last().map(|row| row.cursor.clone());
            for row in rows {
                let seq = row.record.seq;
                let info = snapshot
                    .get::<MessageTable>(&key(&row.record.id))?
                    .filter(|message| {
                        message.session_id == row.record.session_id && message.seq == seq
                    })
                    .ok_or(Error::Incompatible("inconsistent skill status projection"))?
                    .info()?;
                let order = match &info {
                    session_message::Info::Compaction(session_message::Compaction::Completed(
                        completed,
                    )) => (compaction_anchor(&snapshot, id, completed)?, 1u8, seq),
                    session_message::Info::Compaction(_) => (seq, 1u8, seq),
                    _ => (seq, 0u8, seq),
                };
                relevant.push((order, info));
            }
            if done {
                break;
            }
        }
        relevant.sort_by_key(|(order, _)| *order);
        let mut statuses = Vec::new();
        for (_, message) in &relevant {
            fold(&mut statuses, message, |_| true);
        }
        Ok(finish(statuses, instruction_keys))
    }
}

fn compaction_anchor(
    snapshot: &Snapshot,
    id: &session::Id,
    completed: &session_message::CompactionCompleted,
) -> Result<i64, Error> {
    let boundary = completed.boundary.seq.get();
    let revision_key = tuple_key(&[
        KeyPart::String(id.as_lossless()),
        KeyPart::I64(completed.revision.get()),
    ]);
    let Some(digest) = snapshot
        .get::<RevisionTable>(&revision_key)?
        .and_then(|revision| revision.manifest_digest)
    else {
        return Ok(boundary);
    };
    let Some(blob) = snapshot.get::<ManifestTable>(&key(&digest))? else {
        return Ok(boundary);
    };
    let Ok(manifest) = context_manifest::parse_manifest(blob.content.value()) else {
        return Ok(boundary);
    };
    Ok(manifest.summary.map_or(boundary, |summary| {
        summary.covered_through.seq.get().min(boundary)
    }))
}
