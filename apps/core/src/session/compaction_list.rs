use super::{context_manifest::payload_digest, key, projector::record_error, store::Service};
use std::ops::Bound;
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString,
    schema::{Int, NonNegativeInt},
    session, session_compaction,
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec,
    session::{
        AdmissionReceiptTable, MessageTable, PendingTable,
        diagnostics::{History, HistoryTable, Skill, SkillTable, TotalsTable},
    },
    tuple_key,
};

pub const WINDOW: usize = 100;

pub struct Page {
    pub history: session_compaction::History,
    pub older: Option<String>,
}

/// What a Session's own messages amount to, whatever the model reads of them.
#[derive(Debug, PartialEq)]
pub struct Original {
    pub messages: u64,
    /// An estimate from the stored size, never what a provider counted.
    pub estimated_tokens: u64,
    pub earliest: Option<(LosslessString, i64)>,
    /// Whether the first message is still stored.
    pub complete: bool,
}

const BYTES_PER_TOKEN: u64 = 4;
const FINGERPRINT: usize = 32;

/// Names one entry of one Session. Everything else about the page is read from the store.
struct Cursor<'a> {
    session: &'a str,
    created: i64,
    seq: i64,
    job: &'a str,
}

impl<'a> Cursor<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let mut parts = text.split('.');
        let session = parts.next()?;
        let created = parts.next()?.parse().ok()?;
        let seq = parts.next()?.parse().ok()?;
        let job = parts.next()?;
        parts.next().is_none().then_some(Self {
            session,
            created,
            seq,
            job,
        })
    }

    fn text(owner: &LosslessString, created: i64, seq: i64, job: &LosslessString) -> String {
        format!(
            "{}.{created}.{seq}.{}",
            fingerprint(owner),
            fingerprint(job)
        )
    }

    /// The key of the entry this names, if the Session still has it.
    fn resolve(
        &self,
        snapshot: &Snapshot,
        owner: &LosslessString,
    ) -> Result<Option<Vec<u8>>, Error> {
        if self.session != fingerprint(owner) {
            return Ok(None);
        }
        Ok(History::at(snapshot, owner, self.seq)?
            .filter(|row| {
                identity(&row.entry).is_some_and(|(created, job)| {
                    created == self.created && fingerprint(job) == self.job
                })
            })
            .map(|row| HistoryTable::primary_key(&row)))
    }
}

fn fingerprint(value: &LosslessString) -> String {
    let mut digest = payload_digest(&JsonValue::String(value.clone()));
    digest.truncate(FINGERPRINT);
    digest
}

fn identity(entry: &JsonValue) -> Option<(i64, &LosslessString)> {
    let JsonValue::Object(entry) = entry else {
        return None;
    };
    match (entry.get(&"created".into()), entry.get(&"jobID".into())) {
        (Some(JsonValue::Number(created)), Some(JsonValue::String(job))) => {
            Some((*created as i64, job))
        }
        _ => None,
    }
}

/// Whether messages before the earliest one that is left are gone: a compaction covered some that
/// are not there, or the message of the first prompt is missing.
fn shortened(
    snapshot: &Snapshot,
    owner: &LosslessString,
    earliest: Option<i64>,
) -> Result<bool, Error> {
    let prefix = tuple_key(&[KeyPart::String(owner), KeyPart::I64(Skill::COMPACTION)]);
    let first = snapshot
        .scan_ordered::<SkillTable>(
            Bound::Included(&prefix),
            Bound::Unbounded,
            IndexOrder::Ascending,
            1,
        )?
        .pop()
        .filter(|row| &row.owner == owner && row.kind == Skill::COMPACTION);
    if first.is_some_and(|row| earliest.is_none_or(|earliest| earliest > row.boundary)) {
        return Ok(true);
    }
    let owned = key(owner);
    let first = snapshot
        .index_range::<AdmissionReceiptTable>(
            "session_admission_receipt_session_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&owned),
                order: IndexOrder::Ascending,
                after: None,
                limit: 1,
            },
        )?
        .pop();
    Ok(match first {
        Some(receipt)
            if receipt.record.type_.as_str() == Some("user")
                && earliest.is_none_or(|earliest| earliest > receipt.record.admitted_seq) =>
        {
            snapshot
                .get::<MessageTable>(&key(&receipt.record.id))?
                .is_none()
                && snapshot
                    .get::<PendingTable>(&key(&receipt.record.id))?
                    .is_none()
        }
        _ => false,
    })
}

impl Service {
    /// Nothing while an upgrade still prepares the history.
    pub fn original_history(&self, id: &session::Id) -> Result<Option<Original>, Error> {
        let owner = id.as_lossless();
        let (snapshot, size) = self.pipeline.transcript_cache().size(&self.client, id)?;
        let Some(size) = size else {
            return Ok(None);
        };
        let mut lower = Bound::Unbounded;
        let earliest = loop {
            let row = ycoding_store::session::messages(
                &snapshot,
                owner,
                lower,
                Bound::Unbounded,
                IndexOrder::Ascending,
                None,
                1,
            )?
            .pop();
            match row {
                Some(row) if row.record.type_.as_str() == Some("compaction") => {
                    lower = Bound::Excluded(row.record.seq);
                }
                row => break row.map(|row| row.record),
            }
        };
        let complete = !shortened(&snapshot, owner, earliest.as_ref().map(|row| row.seq))?;
        Ok(Some(Original {
            messages: size.messages,
            estimated_tokens: size.bytes.div_ceil(BYTES_PER_TOKEN),
            earliest: earliest.map(|row| (row.id, row.time_created)),
            complete,
        }))
    }

    pub fn compaction_history(
        &self,
        id: &session::Id,
    ) -> Result<session_compaction::History, Error> {
        self.compaction_history_page(id, None, WINDOW)
            .map(|page| page.history)
    }

    pub fn compaction_history_page(
        &self,
        id: &session::Id,
        before: Option<&str>,
        limit: usize,
    ) -> Result<Page, Error> {
        if self.get_cached(id)?.is_none() {
            return Err(Error::Domain {
                kind: "not_found",
                message: "Session not found",
            });
        }
        let snapshot = self.client.snapshot()?;
        let owner = id.as_lossless();
        let prefix = key(owner);
        let upper = match before {
            Some(text) => {
                let cursor = Cursor::parse(text)
                    .map(|cursor| cursor.resolve(&snapshot, owner))
                    .transpose()?
                    .flatten();
                Some(cursor.ok_or(Error::Domain {
                    kind: "invalid_cursor",
                    message: "Compaction history cursor is invalid",
                })?)
            }
            None => None,
        };
        let (count, completed, saved) = snapshot
            .get::<TotalsTable>(&prefix)?
            .map_or((0, 0, 0), |row| (row.count, row.completed, row.saved));
        let limit = limit.clamp(1, WINDOW);
        let continued = upper.is_some();
        let upper = upper.unwrap_or_else(|| {
            let mut end = prefix.clone();
            end.push(u8::MAX);
            end
        });
        let mut rows = snapshot.scan_ordered::<HistoryTable>(
            Bound::Included(&prefix),
            Bound::Excluded(&upper),
            IndexOrder::Descending,
            limit + usize::from(continued),
        )?;
        if !continued && rows.len() as i64 != count.min(limit as i64) {
            return Err(Error::Incompatible("inconsistent compaction history"));
        }
        let truncated = if continued {
            rows.len() > limit
        } else {
            count > limit as i64
        };
        rows.truncate(limit);
        let mut completed_before = completed;
        let first = rows.last().map(|row| (row.seq, row.entry.clone()));
        let mut data = Vec::with_capacity(rows.len());
        for job in rows.into_iter().rev() {
            completed_before -= i64::from(job.saved.is_some());
            data.push(session_compaction::HistoryJob::decode(&job.entry).map_err(record_error)?);
        }
        let older = first.filter(|_| truncated).and_then(|(seq, entry)| {
            identity(&entry).map(|(created, job)| Cursor::text(owner, created, seq, job))
        });
        Ok(Page {
            history: session_compaction::History {
                data,
                truncated,
                completed_before: NonNegativeInt::new(completed_before).map_err(record_error)?,
                completed_count: NonNegativeInt::new(completed).map_err(record_error)?,
                total_saved_tokens: Int::new(saved).map_err(record_error)?,
            },
            older,
        })
    }
}
