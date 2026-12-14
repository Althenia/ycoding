use super::{key, projector::record_error, store::Service};
use std::ops::Bound;
use ycoding_schema::{
    DomainDecode,
    schema::{Int, NonNegativeInt},
    session, session_compaction,
};
use ycoding_store::{
    Error, IndexOrder,
    session::diagnostics::{HistoryTable, TotalsTable},
};

const WINDOW: usize = 100;

impl Service {
    pub fn compaction_history(
        &self,
        id: &session::Id,
    ) -> Result<session_compaction::History, Error> {
        if self.get_cached(id)?.is_none() {
            return Err(Error::Domain {
                kind: "not_found",
                message: "Session not found",
            });
        }
        let snapshot = self.client.snapshot()?;
        let prefix = key(id.as_lossless());
        let totals = snapshot.get::<TotalsTable>(&prefix)?;
        let (count, completed, saved) =
            totals.map_or((0, 0, 0), |row| (row.count, row.completed, row.saved));
        let mut end = prefix.clone();
        end.push(u8::MAX);
        let rows = snapshot.scan_ordered::<HistoryTable>(
            Bound::Included(&prefix),
            Bound::Excluded(&end),
            IndexOrder::Descending,
            WINDOW,
        )?;
        if rows.len() as i64 != count.min(WINDOW as i64) {
            return Err(Error::Incompatible("inconsistent compaction history"));
        }
        let mut completed_before = completed;
        let mut data = Vec::with_capacity(rows.len());
        for job in rows.into_iter().rev() {
            completed_before -= i64::from(job.saved.is_some());
            data.push(session_compaction::HistoryJob::decode(&job.entry).map_err(record_error)?);
        }
        Ok(session_compaction::History {
            data,
            truncated: count > WINDOW as i64,
            completed_before: NonNegativeInt::new(completed_before).map_err(record_error)?,
            completed_count: NonNegativeInt::new(completed).map_err(record_error)?,
            total_saved_tokens: Int::new(saved).map_err(record_error)?,
        })
    }
}
