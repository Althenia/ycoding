use super::{Service, budget::Spend, evidence::Source, key, model::indexed, transcript};
use crate::session::prompt_cache::sha256;
use serde::Serialize;
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use ycoding_ai::llm::ToolResultValue;
use ycoding_schema::{JsonValue, agent, parse_json, stringify_json, usage_anchor};
use ycoding_store::{
    Error,
    session::{AdmissionReceiptTable, SessionTable},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Search,
    Detail,
    MissingRange,
    ContinueSearch,
    Reuse,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Next {
    UseEvidence,
    MissingRange,
    ContinueSearch,
    Stop,
    Revalidate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub explicit: bool,
    pub first: Decision,
    pub last: Decision,
    pub next: Next,
    pub attempts: u32,
    pub scans: u32,
    pub reuses: u32,
    pub missing_ranges: u32,
    pub facts: u32,
    pub omitted: u32,
    pub stops: u32,
    pub revalidations: u32,
    pub bytes: u64,
}

impl Progress {
    pub(super) fn invalidate(&mut self) {
        self.facts = 0;
        self.next = Next::Revalidate;
        self.revalidations = self.revalidations.saturating_add(1);
    }
}

#[derive(Default)]
pub(super) struct Delivery {
    pub(super) allowance: AtomicUsize,
    pending: Mutex<Vec<Pending>>,
}

pub(super) struct Receipt {
    owner: Weak<Delivery>,
    selected: AtomicBool,
    structured: AtomicBool,
}

impl Receipt {
    pub(super) fn new(batch: Option<&Arc<Delivery>>) -> Self {
        Self {
            owner: batch.map(Arc::downgrade).unwrap_or_default(),
            selected: AtomicBool::new(batch.is_none()),
            structured: AtomicBool::new(batch.is_none()),
        }
    }

    pub(super) fn available(&self, batch: Option<&Arc<Delivery>>) -> bool {
        self.selected.load(Ordering::Acquire)
            || batch.is_some_and(|batch| self.owner.as_ptr() == Arc::as_ptr(batch))
    }

    pub(super) fn issued(&self, batch: Option<&Arc<Delivery>>) -> bool {
        self.structured.load(Ordering::Acquire)
            || batch.is_some_and(|batch| self.owner.as_ptr() == Arc::as_ptr(batch))
    }
}

struct Pending {
    source: Weak<Source>,
    decision: Decision,
    next: Next,
    receipt: Option<Arc<Receipt>>,
    value: String,
    text: Option<String>,
}

impl Pending {
    fn settle(self, selected: Option<(usize, bool)>) {
        let Some(source) = self.source.upgrade().filter(|source| source.valid()) else {
            return;
        };
        if let Some((_, structured)) = selected
            && let Some(receipt) = self.receipt
        {
            receipt.structured.store(structured, Ordering::Release);
            receipt.selected.store(true, Ordering::Release);
        }
        if source.scope.input.is_none() {
            return;
        }
        let mut state = source.progress.lock().unwrap_or_else(|e| e.into_inner());
        let progress = state.get_or_insert(Progress {
            explicit: source.scope.research,
            first: self.decision,
            last: self.decision,
            next: self.next,
            attempts: 0,
            scans: 0,
            reuses: 0,
            missing_ranges: 0,
            facts: 0,
            omitted: 0,
            stops: 0,
            revalidations: 0,
            bytes: 0,
        });
        progress.last = self.decision;
        progress.attempts = progress.attempts.saturating_add(1);
        match self.decision {
            Decision::Reuse => progress.reuses = progress.reuses.saturating_add(1),
            Decision::Stop => progress.stops = progress.stops.saturating_add(1),
            decision => {
                progress.scans = progress.scans.saturating_add(1);
                if decision == Decision::MissingRange {
                    progress.missing_ranges = progress.missing_ranges.saturating_add(1);
                }
            }
        }
        if let Some((bytes, structured)) = selected {
            progress.bytes = progress.bytes.saturating_add(bytes as u64);
            progress.facts = progress
                .facts
                .saturating_add(u32::from(self.text.is_some()));
            progress.next = if structured {
                self.next
            } else {
                Next::UseEvidence
            };
        } else {
            progress.omitted = progress.omitted.saturating_add(1);
            progress.next = Next::Revalidate;
        }
    }
}

impl super::Access {
    pub(super) fn returned(
        &self,
        source: &Arc<Source>,
        decision: Decision,
        next: Next,
        receipt: Option<Arc<Receipt>>,
        value: &JsonValue,
        encoded: usize,
    ) {
        let Some(delivery) = &self.delivery else {
            return;
        };
        let text = match value {
            JsonValue::Object(fields) => match fields.get(&"text".into()) {
                Some(JsonValue::String(text)) => {
                    text.as_str().filter(|s| !s.is_empty()).map(sha256)
                }
                _ => None,
            },
            _ => None,
        };
        if text.is_some() {
            delivery.allowance.fetch_add(encoded, Ordering::Release);
        } else {
            delivery.allowance.fetch_max(1, Ordering::Release);
        }
        delivery
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Pending {
                source: Arc::downgrade(source),
                decision,
                next,
                receipt,
                value: sha256(&stringify_json(value)),
                text,
            });
    }

    pub(crate) fn finish_output(&self, result: Option<&ToolResultValue>) {
        let Some(delivery) = &self.delivery else {
            return;
        };
        let pending =
            std::mem::take(&mut *delivery.pending.lock().unwrap_or_else(|e| e.into_inner()));
        if pending.is_empty() {
            return;
        }
        let mut selected = std::collections::BTreeMap::new();
        let mut include = |value: &str| {
            let count = selected
                .entry(sha256(value))
                .or_insert((0usize, value.len()));
            count.0 += 1;
        };
        if let Some(result) = result
            && let Some(text) = result.to_text().as_str()
            && text.len() <= super::PAGE_BYTES
        {
            include(text);
            if text.starts_with('[')
                && let Ok(JsonValue::Array(items)) = parse_json(text)
            {
                for item in items {
                    if let JsonValue::String(value) = &item
                        && let Some(text) = value.as_str()
                    {
                        include(text);
                    } else if crate::session::readable::history_action(&item) {
                        include(&stringify_json(&item));
                    }
                }
            }
        }
        for record in pending {
            let delivery = std::iter::once(&record.value)
                .chain(record.text.as_ref())
                .find_map(|id| {
                    let (count, length) = selected.get_mut(id)?;
                    *count = count.checked_sub(1)?;
                    Some((*length, id == &record.value))
                });
            record.settle(delivery);
        }
    }
}

impl Service {
    pub async fn history_progress(
        &self,
        anchor: &usage_anchor::Ref,
        agent: &agent::Id,
    ) -> Result<Option<Progress>, Error> {
        let pipeline = self.pipeline.clone();
        let Some(source) = pipeline.transcript_cache().evidence.current(anchor, agent) else {
            return Ok(None);
        };
        let anchor = anchor.clone();
        self.pipeline
            .read_transcript(move |snapshot| {
                let id = &anchor.session_id;
                let input = key(anchor.input_id.as_lossless());
                let Some(row) = snapshot.get::<SessionTable>(&key(id.as_lossless()))? else {
                    return Ok(None);
                };
                if !source.scope.visible(&row)
                    || row.time_archived.is_some()
                    || row
                        .agent
                        .as_ref()
                        .is_some_and(|agent| agent != &source.scope.agent)
                    || !indexed(&snapshot, id, "user", 1)?
                        .first()
                        .is_some_and(|cursor| {
                            cursor.primary_key == input
                                && transcript::sequence(&cursor.logical_key)
                                    == Some(source.scope.request)
                        })
                    || !snapshot
                        .get::<AdmissionReceiptTable>(&input)?
                        .is_some_and(|receipt| {
                            &receipt.session_id == id.as_lossless()
                                && receipt.caused_by.is_none()
                                && receipt.input_origin.as_ref().and_then(|v| v.as_str())
                                    == Some("direct")
                        })
                {
                    return Ok(None);
                }
                let spent = Spend::load(&snapshot, id.as_lossless())?;
                let progress = *source.progress.lock().unwrap_or_else(|e| e.into_inner());
                Ok(progress.filter(|p| {
                    spent.is_some_and(|s| s.matches(&source.scope, p.scans))
                        && pipeline.transcript_cache().evidence.observed(&snapshot)
                        && source.valid()
                }))
            })
            .await
    }
}
