use super::{
    Access, Decision, Progress,
    excerpt::Answer,
    key,
    model::{Query, Scope},
    progress::Receipt,
    transcript,
};
use crate::{
    exec::budgets::{AllocationLease, BudgetRegistry, CacheOwner},
    session::step_boundary::{Keyed, Registry},
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_schema::{LosslessString, session_message, usage_anchor};
use ycoding_store::{
    Snapshot, TableSpec,
    session::{
        TranscriptBodyTable, TranscriptCheckpointTable, TranscriptEpochTable,
        TranscriptRebuildTable, TranscriptRetirementTable, TranscriptRowTable,
    },
};

const OWNERS: usize = 32;
const ANSWERS: usize = 64;
const LIFETIME: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(in crate::session) struct Evidence {
    turns: Registry<async_lock::Mutex<()>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    observed: u64,
    entries: VecDeque<Arc<Source>>,
}

pub(super) struct Source {
    owner: Vec<u8>,
    pub(super) scope: Scope,
    valid: AtomicBool,
    created: Instant,
    answers: Mutex<VecDeque<Entry>>,
    pub(super) progress: Mutex<Option<Progress>>,
}

struct Entry {
    query: String,
    answer: Answer,
    receipt: Arc<Receipt>,
    _lease: AllocationLease<'static>,
}

impl Evidence {
    pub(super) fn turn(&self, id: &LosslessString) -> Arc<Keyed<async_lock::Mutex<()>>> {
        Keyed::acquire(&self.turns, id.clone(), || async_lock::Mutex::new(()))
    }

    pub(super) fn observed(&self, snapshot: &Snapshot) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        snapshot
            .projection_position()
            .is_some_and(|at| at <= state.observed)
    }

    pub(super) fn current(
        &self,
        anchor: &usage_anchor::Ref,
        agent: &LosslessString,
    ) -> Option<Arc<Source>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .iter()
            .find(|entry| {
                entry.scope.id == anchor.session_id
                    && entry.scope.input.as_ref() == Some(&anchor.input_id)
                    && &entry.scope.agent == agent
                    && entry.valid()
            })
            .cloned()
    }

    pub(super) fn source(&self, snapshot: &Snapshot, scope: Scope) -> Arc<Source> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let stable = snapshot.projection_position() == Some(state.observed);
        let mut progress = None;
        let mut created = Instant::now();
        if let Some(at) = state
            .entries
            .iter()
            .position(|entry| entry.scope.id == scope.id)
            && let Some(source) = state.entries.remove(at)
        {
            if stable && source.scope.same(&scope) && source.valid() {
                state.entries.push_back(source.clone());
                return source;
            }
            if stable && source.scope.same_request(&scope) && source.created.elapsed() < LIFETIME {
                progress = *source.progress.lock().unwrap_or_else(|e| e.into_inner());
                created = source.created;
                if !source.valid()
                    && let Some(progress) = &mut progress
                {
                    progress.invalidate();
                }
            }
            source.invalidate();
        }
        if state.entries.len() == OWNERS
            && let Some(entry) = state.entries.pop_front()
        {
            entry.invalidate();
        }
        let source = Arc::new(Source {
            owner: key(scope.id.as_lossless()),
            scope,
            valid: AtomicBool::new(true),
            created,
            answers: Mutex::default(),
            progress: Mutex::new(progress),
        });
        state.entries.push_back(source.clone());
        source
    }

    pub(in crate::session) fn observe(
        &self,
        position: u64,
        tables: &[&str],
        keys: &[(&str, Vec<u8>)],
    ) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.observed = state.observed.max(position);
        if state.entries.is_empty() {
            return;
        }
        let rebuild = tables.contains(&TranscriptRebuildTable::NAME);
        state.entries.retain(|entry| {
            let changed = rebuild
                || keys.iter().any(|(table, key)| match *table {
                    TranscriptEpochTable::NAME
                    | TranscriptCheckpointTable::NAME
                    | TranscriptRetirementTable::NAME => key == &entry.owner,
                    TranscriptRowTable::NAME
                    | TranscriptBodyTable::NAME
                    | "session_message_session_seq_idx" => {
                        key.starts_with(&entry.owner)
                            && transcript::sequence(key).is_none_or(|seq| seq < entry.scope.step)
                    }
                    _ => false,
                });
            if changed {
                entry.invalidate();
            }
            entry.created.elapsed() < LIFETIME
        });
    }

    pub(in crate::session) fn trim(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for source in state.entries.drain(..) {
            source.invalidate();
        }
    }
}

impl Source {
    fn invalidate(&self) {
        self.valid.store(false, Ordering::Release);
        self.answers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub(super) fn valid(&self) -> bool {
        self.valid.load(Ordering::Acquire) && self.created.elapsed() < LIFETIME
    }

    pub(super) fn plan(
        &self,
        query: &Query,
        fingerprint: &str,
        access: &Access,
    ) -> (Decision, Option<Answer>) {
        let answers = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        let mut decision = match query {
            Query::Search(_, Some(_)) => Decision::ContinueSearch,
            Query::Search(..) => Decision::Search,
            Query::At(..) => Decision::Detail,
        };
        for entry in answers
            .iter()
            .filter(|entry| entry.receipt.available(access.delivery.as_ref()))
        {
            if entry.query == fingerprint {
                return (Decision::Reuse, Some(entry.answer.clone()));
            }
            if let Query::At(id, offset) = query {
                if let Some(detail) = entry.answer.detail(id, *offset) {
                    return (Decision::Reuse, Some(detail));
                }
                if entry.answer.continues(id, *offset) {
                    decision = Decision::MissingRange;
                }
            }
        }
        (decision, None)
    }

    pub(super) fn covered(
        &self,
        id: &session_message::Id,
        access: &Access,
    ) -> Vec<std::ops::Range<u64>> {
        let mut parts: Vec<_> = self
            .answers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|entry| entry.receipt.available(access.delivery.as_ref()))
            .filter_map(|entry| entry.answer.range(id))
            .collect();
        parts.sort_by_key(|part| part.start);
        let mut ranges: Vec<std::ops::Range<u64>> = Vec::new();
        for part in parts {
            if let Some(last) = ranges.last_mut()
                && part.start <= last.end
            {
                last.end = last.end.max(part.end);
            } else {
                ranges.push(part);
            }
        }
        ranges
    }

    pub(super) fn insert(
        &self,
        query: String,
        answer: Answer,
        access: &Access,
    ) -> Option<Arc<Receipt>> {
        let bytes =
            (size_of::<Entry>() + size_of::<Receipt>() + query.capacity() + answer.heap_bytes())
                as u64;
        let mut answers = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        if answers.len() == ANSWERS {
            answers.pop_front();
        }
        if let Ok(lease) = BudgetRegistry::global().try_reserve(
            CacheOwner::HistoricalTranscriptWindows,
            bytes,
            bytes,
            false,
        ) {
            let receipt = Arc::new(Receipt::new(access.delivery.as_ref()));
            answers.push_back(Entry {
                query,
                answer,
                receipt: receipt.clone(),
                _lease: lease,
            });
            return Some(receipt);
        }
        None
    }
}
