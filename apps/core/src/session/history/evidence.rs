use super::{
    Access, Progress,
    budget::Lookup,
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
        AdmissionReceiptTable, Event, MessageTable, SessionTable, TranscriptBodyTable,
        TranscriptCheckpointTable, TranscriptEpochTable, TranscriptRebuildTable,
        TranscriptRetirementTable, TranscriptRowTable,
    },
};

const OWNERS: usize = 32;
const ANSWERS: usize = 64;
const DELTAS: usize = 64;
const LIFETIME: Duration = Duration::from_secs(300);
const TRACKED: [&str; 9] = [
    TranscriptRebuildTable::NAME,
    TranscriptEpochTable::NAME,
    TranscriptCheckpointTable::NAME,
    TranscriptRetirementTable::NAME,
    TranscriptRowTable::NAME,
    TranscriptBodyTable::NAME,
    MessageTable::NAME,
    SessionTable::NAME,
    AdmissionReceiptTable::NAME,
];
const ALL_TRACKED: u16 = (1 << TRACKED.len()) - 1;

fn tracked_index(table: &str) -> Option<usize> {
    TRACKED.iter().position(|name| *name == table)
}

fn table_mask(tables: &[&str]) -> u16 {
    if tables.is_empty() {
        return ALL_TRACKED;
    }
    let mut mask = 0u16;
    for table in tables {
        if let Some(index) = tracked_index(table) {
            mask |= 1 << index;
        }
    }
    mask
}

fn apply_mask(versions: &mut [u64; TRACKED.len()], mask: u16) {
    for (index, version) in versions.iter_mut().enumerate() {
        if mask & (1 << index) != 0 {
            *version = version.saturating_add(1);
        }
    }
}

fn snapshot_versions(snapshot: &Snapshot) -> Option<[u64; TRACKED.len()]> {
    Some([
        snapshot.table_version::<TranscriptRebuildTable>()?,
        snapshot.table_version::<TranscriptEpochTable>()?,
        snapshot.table_version::<TranscriptCheckpointTable>()?,
        snapshot.table_version::<TranscriptRetirementTable>()?,
        snapshot.table_version::<TranscriptRowTable>()?,
        snapshot.table_version::<TranscriptBodyTable>()?,
        snapshot.table_version::<MessageTable>()?,
        snapshot.table_version::<SessionTable>()?,
        snapshot.table_version::<AdmissionReceiptTable>()?,
    ])
}

#[derive(Default)]
pub(in crate::session) struct Evidence {
    turns: Registry<async_lock::Mutex<()>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    observed: u64,
    seeded: bool,
    versions: Option<[u64; TRACKED.len()]>,
    deltas: VecDeque<(u64, u16)>,
    pending: Option<(u64, [u64; TRACKED.len()])>,
    entries: VecDeque<Arc<Source>>,
}

impl State {
    fn seed_from_snapshot(&mut self, pos: u64, versions: [u64; TRACKED.len()]) {
        if self.versions.is_some() {
            return;
        }
        if pos == self.observed {
            self.versions = Some(versions);
            self.deltas.clear();
            self.pending = None;
            return;
        }
        if pos < self.observed {
            let Some(next) = pos.checked_add(1) else {
                return;
            };
            let Some(start) = self.deltas.iter().position(|(at, _)| *at == next) else {
                return;
            };
            let mut last = pos;
            let mut reconstructed = versions;
            for (at, mask) in self.deltas.iter().skip(start) {
                if Some(*at) != last.checked_add(1) {
                    return;
                }
                apply_mask(&mut reconstructed, *mask);
                last = *at;
            }
            if last != self.observed {
                return;
            }
            self.versions = Some(reconstructed);
            self.deltas.clear();
            self.pending = None;
            return;
        }
        match self.pending {
            Some((existing, existing_versions)) if existing == pos => {
                if existing_versions != versions {
                    self.pending = None;
                }
            }
            Some((existing, _)) if existing > pos => {}
            _ => {
                self.pending = Some((pos, versions));
            }
        }
    }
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
    follow: Option<String>,
    step: i64,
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
        let Some(versions) = state.versions else {
            return false;
        };
        snapshot_versions(snapshot) == Some(versions)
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
        let current = snapshot_versions(snapshot);
        if state.versions.is_none()
            && let (Some(pos), Some(versions)) = (snapshot.projection_position(), current)
        {
            state.seed_from_snapshot(pos, versions);
        }
        let stable = current.is_some() && current == state.versions;
        let mut progress = None;
        let mut answers = VecDeque::new();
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
                if source.valid() && source.scope.carries(&scope) && source.scope.step < scope.step
                {
                    answers = std::mem::take(
                        &mut *source.answers.lock().unwrap_or_else(|e| e.into_inner()),
                    );
                    answers.retain(|entry| entry.follow.is_some() && entry.receipt.issued(None));
                }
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
            answers: Mutex::new(answers),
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
        events: &[Event],
    ) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let seed = tables.is_empty() && keys.is_empty() && events.is_empty();
        if seed {
            if !state.seeded {
                state.seeded = true;
                state.observed = state.observed.max(position);
            }
            return;
        }
        if position < state.observed {
            return;
        }
        let gap = state.seeded && position > state.observed.saturating_add(1);
        let rollback = position == state.observed;
        state.seeded = true;
        state.observed = position;
        if gap || rollback {
            state.deltas.clear();
            if gap
                && let Some((pending_pos, pending_versions)) = state.pending
                && pending_pos == position
            {
                state.versions = Some(pending_versions);
                state.pending = None;
            } else {
                state.versions = None;
                if rollback
                    || state
                        .pending
                        .is_some_and(|(pending_pos, _)| pending_pos < position)
                {
                    state.pending = None;
                }
            }
            for source in state.entries.drain(..) {
                source.invalidate();
            }
            return;
        }
        let mask = table_mask(tables);
        if let Some(versions) = &mut state.versions {
            apply_mask(versions, mask);
        } else if let Some((pending_pos, pending_versions)) = state.pending
            && pending_pos == position
        {
            state.versions = Some(pending_versions);
            state.pending = None;
            state.deltas.clear();
        } else {
            if state.deltas.len() == DELTAS {
                state.deltas.pop_front();
            }
            state.deltas.push_back((position, mask));
        }
        if state.entries.is_empty() {
            return;
        }
        let rebuild = tables.contains(&TranscriptRebuildTable::NAME);
        let has_key = |name: &str| keys.iter().any(|(table, _)| *table == name);
        let bulk = tables.iter().any(|table| {
            matches!(
                *table,
                TranscriptRetirementTable::NAME | AdmissionReceiptTable::NAME
            )
        }) || [
            TranscriptEpochTable::NAME,
            TranscriptCheckpointTable::NAME,
            SessionTable::NAME,
        ]
        .iter()
        .any(|name| tables.contains(name) && !has_key(name))
            || ((tables.contains(&TranscriptRowTable::NAME)
                || tables.contains(&TranscriptBodyTable::NAME))
                && !has_key(TranscriptRowTable::NAME)
                && !has_key(TranscriptBodyTable::NAME))
            || (tables.contains(&MessageTable::NAME)
                && !has_key("session_message_session_seq_idx"));
        state.entries.retain(|entry| {
            let changed = rebuild
                || bulk
                || events.iter().any(|event| {
                    matches!(
                        event.type_.as_str(),
                        Some(
                            "session.revert.staged.1"
                                | "session.revert.cleared.1"
                                | "session.revert.committed.1"
                                | "session.agent.selected.1"
                                | "session.archived.2"
                                | "session.unarchived.2"
                                | "session.deleted.2"
                                | "session.moved.1"
                        )
                    ) && key(&event.aggregate_id) == entry.owner
                })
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
    ) -> (Lookup, Option<Answer>) {
        let answers = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        let ordinary = match query {
            Query::Search(..) => Lookup::Search,
            Query::At(..) => Lookup::Detail,
        };
        let mut issued = false;
        let mut covered = false;
        for entry in answers
            .iter()
            .filter(|entry| entry.receipt.available(access.delivery.as_ref()))
        {
            if entry.step == self.scope.step && entry.query == fingerprint {
                return (ordinary, Some(entry.answer.clone()));
            }
            if let Query::At(id, offset) = query {
                if entry.step == self.scope.step
                    && let Some(detail) = entry.answer.detail(id, *offset)
                {
                    return (ordinary, Some(detail));
                }
                covered |= entry
                    .answer
                    .range(id)
                    .is_some_and(|range| range.contains(offset));
            }
            issued |= entry.follow.as_deref() == Some(fingerprint)
                && entry.receipt.issued(access.delivery.as_ref());
        }
        let lookup = match query {
            Query::At(..) if issued && !covered => Lookup::MissingRange,
            Query::Search(_, Some(_)) if issued => Lookup::OlderPage,
            _ => ordinary,
        };
        (lookup, None)
    }

    pub(super) fn consume(&self, fingerprint: &str) {
        let mut answers = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        for entry in answers
            .iter_mut()
            .filter(|entry| entry.follow.as_deref() == Some(fingerprint))
        {
            entry.follow = None;
        }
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
        request: &Query,
        query: String,
        answer: Answer,
        access: &Access,
    ) -> Option<Arc<Receipt>> {
        let follow = request.continuation(&answer);
        let bytes = (size_of::<Entry>()
            + size_of::<Receipt>()
            + query.capacity()
            + answer.heap_bytes()
            + follow.as_ref().map_or(0, String::capacity)) as u64;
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
                follow,
                step: self.scope.step,
                answer,
                receipt: receipt.clone(),
                _lease: lease,
            });
            return Some(receipt);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::{JsonValue, LosslessString, parse_json, session};
    use ycoding_store::{
        Metadata, Options, Store,
        analytics::facts::{self, CursorTable},
        native,
        project::{Project, ProjectTable},
        resources::{Kv, KvTable},
        session::{
            AdmissionReceipt, AdmissionReceiptTable, Document, Message, MessageTable, Session,
            SessionTable,
        },
    };

    fn test_store(seed: u8) -> Store {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([seed; 16], 1),
        )
        .unwrap();
        store
            .submit(|tx| {
                ProjectTable::put(
                    tx,
                    &Project {
                        id: "global".into(),
                        worktree: "/tmp".into(),
                        vcs: None,
                        name: Some("Global".into()),
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: Vec::new(),
                        commands: None,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        store
    }

    fn test_scope(id: &str, step: i64, request: i64) -> Scope {
        Scope::for_test(
            session::Id::new(id).unwrap(),
            session_message::Id::new("msg_step").unwrap(),
            step,
            request,
            false,
        )
    }

    fn test_session(id: &str) -> Session {
        Session {
            id: id.into(),
            project_id: "global".into(),
            workspace_id: None,
            parent_id: None,
            fork_session_id: None,
            fork_message_id: None,
            fork_seq: None,
            directory: "/tmp".into(),
            path: None,
            title: "t".into(),
            cost: 0.0,
            tokens_input: 0,
            tokens_output: 0,
            tokens_reasoning: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
            revert: None,
            permission: None,
            autonomy: None,
            autonomy_revision: 0,
            orchestration_revision: 0,
            agent: Some("test".into()),
            model: None,
            profile_binding: None,
            daybreak: None,
            time_created: 1,
            time_updated: 1,
            time_archived: None,
            time_active: None,
            time_pinned: None,
            time_suspended: None,
            usage_pruned_through: None,
            origin: None,
            scope: "bound".into(),
            time_removed: None,
        }
    }

    fn kv(name: &str, val: &str) -> Kv {
        Kv {
            key: name.into(),
            value: Document::new(JsonValue::String(val.into())).unwrap(),
            time_created: 1,
            time_updated: 1,
        }
    }

    fn seeded_evidence(snapshot: &Snapshot) -> Evidence {
        let evidence = Evidence::default();
        evidence.observe(snapshot.projection_position().unwrap(), &[], &[], &[]);
        evidence
    }

    fn insert_answer(source: &Source) {
        let access = Access::for_step(4096);
        let query = Query::Search(
            crate::session::history::Needle::for_model("needle").unwrap(),
            None,
        );
        let _ = source.insert(
            &query,
            "q1".into(),
            Answer::unfinished(&source.scope.id, 10),
            &access,
        );
        *source.progress.lock().unwrap() = Some(Progress {
            explicit: false,
            first: crate::session::history::Decision::Search,
            last: crate::session::history::Decision::Search,
            next: crate::session::history::Next::ContinueSearch,
            attempts: 1,
            scans: 1,
            reuses: 0,
            missing_ranges: 0,
            facts: 0,
            omitted: 0,
            stops: 0,
            revalidations: 0,
            bytes: 128,
        });
    }

    #[test]
    fn unrelated_kv_and_cursor_undershoot_preserves_source_answers_and_progress() {
        let store = test_store(81);
        let snap_base = store.client().transcript_snapshot().unwrap();
        let evidence = seeded_evidence(&snap_base);
        let scope = test_scope("ses_ev_under", 10, 1);
        let first = evidence.source(&snap_base, scope.clone());
        insert_answer(&first);

        // Simulate unrelated [kv] and [consumer_cursor] commits publishing while reader holds older pinned snapshot.
        store
            .submit(|tx| KvTable::put(tx, &kv("unrelated-1", "a")))
            .unwrap()
            .wait()
            .unwrap();
        let pos1 = store.client().projection_position();
        evidence.observe(pos1, &[KvTable::NAME], &[], &[]);
        facts::ensure_consumer(&store.client(), "consumer-a").unwrap();
        let pos2 = store.client().projection_position();
        evidence.observe(pos2, &[CursorTable::NAME], &[], &[]);

        // Direction 1: snap_base is -2 behind evidence's observed position.
        assert_eq!(snap_base.projection_position().unwrap() + 2, pos2);
        assert!(evidence.observed(&snap_base));
        let reused = evidence.source(&snap_base, scope);
        assert!(
            Arc::ptr_eq(&first, &reused),
            "unrelated kv/consumer_cursor undershoot must not drop the cached Source"
        );
        assert!(first.valid());
        assert_eq!(reused.progress.lock().unwrap().unwrap().scans, 1);
    }

    #[test]
    fn unrelated_kv_and_cursor_overshoot_preserves_source_and_observed() {
        let store = test_store(82);
        let snap_base = store.client().transcript_snapshot().unwrap();
        let evidence = seeded_evidence(&snap_base);
        let scope = test_scope("ses_ev_over", 10, 1);
        let first = evidence.source(&snap_base, scope.clone());
        insert_answer(&first);

        // Commit unrelated [kv] and [consumer_cursor] WITHOUT calling evidence.observe yet
        // (exact even overshoot between stabilize() and publish()).
        store
            .submit(|tx| KvTable::put(tx, &kv("unrelated-2", "b")))
            .unwrap()
            .wait()
            .unwrap();
        facts::ensure_consumer(&store.client(), "consumer-b").unwrap();
        let snap_ahead = store.client().transcript_snapshot().unwrap();
        assert_eq!(
            snap_ahead.projection_position().unwrap(),
            snap_base.projection_position().unwrap() + 2
        );

        assert!(
            evidence.observed(&snap_ahead),
            "unrelated kv/consumer_cursor overshoot must not fail observed()"
        );
        let reused = evidence.source(&snap_ahead, scope);
        assert!(
            Arc::ptr_eq(&first, &reused),
            "unrelated kv/consumer_cursor overshoot must not drop the cached Source"
        );
        assert!(first.valid());
        assert_eq!(reused.progress.lock().unwrap().unwrap().scans, 1);
    }

    #[test]
    fn unpublished_history_table_overshoot_fails_closed_for_message_session_and_receipt() {
        // MessageTable overshoot (even after unrelated KvTable commit).
        {
            let store = test_store(83);
            store
                .submit(|tx| SessionTable::put(tx, &test_session("ses_ev_msg_over")))
                .unwrap()
                .wait()
                .unwrap();
            let snap_base = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap_base);
            let scope = test_scope("ses_ev_msg_over", 10, 1);
            let first = evidence.source(&snap_base, scope.clone());
            insert_answer(&first);

            // Publish an unrelated KvTable commit first, then commit MessageTable without publishing.
            store
                .submit(|tx| KvTable::put(tx, &kv("k", "v")))
                .unwrap()
                .wait()
                .unwrap();
            evidence.observe(
                store.client().projection_position(),
                &[KvTable::NAME],
                &[],
                &[],
            );
            store
                .submit(|tx| {
                    MessageTable::put(
                        tx,
                        &Message {
                            id: "msg_1".into(),
                            session_id: "ses_ev_msg_over".into(),
                            type_: "user".into(),
                            seq: 1,
                            time_created: 1,
                            time_updated: 1,
                            data: parse_json(r#"{"text":"changed","time":{"created":1}}"#).unwrap(),
                        },
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
            let snap_ahead = store.client().transcript_snapshot().unwrap();
            assert!(!evidence.observed(&snap_ahead));
            let next = evidence.source(&snap_ahead, scope);
            assert!(!Arc::ptr_eq(&first, &next));
            assert!(!first.valid());
            assert!(next.progress.lock().unwrap().is_none());
        }

        // SessionTable overshoot (revert/permission/agent change before publish).
        {
            let store = test_store(84);
            let snap_base = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap_base);
            let scope = test_scope("ses_ev_ses_over", 10, 1);
            let first = evidence.source(&snap_base, scope.clone());
            insert_answer(&first);

            store
                .submit(|tx| SessionTable::put(tx, &test_session("ses_ev_ses_over")))
                .unwrap()
                .wait()
                .unwrap();
            let snap_ahead = store.client().transcript_snapshot().unwrap();
            assert!(!evidence.observed(&snap_ahead));
            let next = evidence.source(&snap_ahead, scope);
            assert!(!Arc::ptr_eq(&first, &next));
            assert!(!first.valid());
            assert!(next.progress.lock().unwrap().is_none());
        }

        // AdmissionReceiptTable overshoot before publish.
        {
            let store = test_store(85);
            store
                .submit(|tx| SessionTable::put(tx, &test_session("ses_ev_adm_over")))
                .unwrap()
                .wait()
                .unwrap();
            let snap_base = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap_base);
            let scope = test_scope("ses_ev_adm_over", 10, 1);
            let first = evidence.source(&snap_base, scope.clone());
            insert_answer(&first);

            store
                .submit(|tx| {
                    AdmissionReceiptTable::put(
                        tx,
                        &AdmissionReceipt {
                            id: "msg_adm".into(),
                            session_id: "ses_ev_adm_over".into(),
                            type_: "user".into(),
                            delivery: Some("steer".into()),
                            admitted_seq: 1,
                            time_created: 1,
                            text_digest: None,
                            input_origin: Some("direct".into()),
                            coordination_group_id: None,
                            notice_source: None,
                            notice_group_id: None,
                            notice_member_session_id: None,
                            notice_member_sequence: None,
                            caused_by: None,
                            goal_decision: None,
                        },
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
            let snap_ahead = store.client().transcript_snapshot().unwrap();
            assert!(!evidence.observed(&snap_ahead));
            let next = evidence.source(&snap_ahead, scope);
            assert!(!Arc::ptr_eq(&first, &next));
            assert!(!first.valid());
            assert!(next.progress.lock().unwrap().is_none());
        }
    }

    #[test]
    fn history_table_undershoot_fails_closed() {
        let store = test_store(86);
        store
            .submit(|tx| SessionTable::put(tx, &test_session("ses_other")))
            .unwrap()
            .wait()
            .unwrap();
        let snap_base = store.client().transcript_snapshot().unwrap();
        let evidence = seeded_evidence(&snap_base);
        let scope = test_scope("ses_ev_msg_under", 10, 1);
        let first = evidence.source(&snap_base, scope.clone());
        insert_answer(&first);

        // MessageTable write commits and publishes (for a different session so key filter doesn't fire).
        store
            .submit(|tx| {
                MessageTable::put(
                    tx,
                    &Message {
                        id: "msg_other".into(),
                        session_id: "ses_other".into(),
                        type_: "user".into(),
                        seq: 1,
                        time_created: 1,
                        time_updated: 1,
                        data: parse_json(r#"{"text":"other","time":{"created":1}}"#).unwrap(),
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        let pos = store.client().projection_position();
        evidence.observe(
            pos,
            &[MessageTable::NAME],
            &[(
                "session_message_session_seq_idx",
                ycoding_store::tuple_key(&[
                    ycoding_store::KeyPart::String(&"ses_other".into()),
                    ycoding_store::KeyPart::I64(1),
                ]),
            )],
            &[],
        );
        // Old pinned snapshot is behind the observed MessageTable change -> must NOT be stable.
        let next = evidence.source(&snap_base, scope);
        assert!(!Arc::ptr_eq(&first, &next));
        assert!(!first.valid());
        assert!(next.progress.lock().unwrap().is_none());
    }

    #[test]
    fn observe_gap_and_table_only_transcript_or_bulk_message_mutations_invalidate() {
        // Table-only TranscriptBodyTable / TranscriptRetirementTable / TranscriptRebuildTable / bulk MessageTable / bulk SessionTable mutations.
        for table in [
            TranscriptBodyTable::NAME,
            TranscriptRetirementTable::NAME,
            TranscriptRebuildTable::NAME,
            MessageTable::NAME,
            SessionTable::NAME,
            AdmissionReceiptTable::NAME,
        ] {
            let store = test_store(87);
            let snap = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap);
            let scope = test_scope("ses_ev_tbl", 10, 1);
            let first = evidence.source(&snap, scope.clone());
            insert_answer(&first);
            let next_pos = snap.projection_position().unwrap() + 1;
            evidence.observe(next_pos, &[table], &[], &[]);
            assert!(!first.valid(), "{table} table-only commit must invalidate");
        }

        // Gap in observe() invalidates cached entries and resets tracked versions.
        let store = test_store(88);
        let snap = store.client().transcript_snapshot().unwrap();
        let evidence = seeded_evidence(&snap);
        let scope = test_scope("ses_ev_gap", 10, 1);
        let first = evidence.source(&snap, scope.clone());
        insert_answer(&first);
        let jump = snap.projection_position().unwrap() + 3;
        evidence.observe(jump, &[KvTable::NAME], &[], &[]);
        assert!(!first.valid(), "position gap must invalidate cached Source");
        let after_gap = evidence.source(&snap, scope);
        assert!(!Arc::ptr_eq(&first, &after_gap));
        assert!(after_gap.progress.lock().unwrap().is_none());

        // Revert event invalidates the matching session only.
        let store = test_store(89);
        let snap = store.client().transcript_snapshot().unwrap();
        let evidence = seeded_evidence(&snap);
        let s1 = evidence.source(&snap, test_scope("ses_rev_1", 10, 1));
        let s2 = evidence.source(&snap, test_scope("ses_rev_2", 10, 1));
        let event = Event {
            id: "evt_1".into(),
            aggregate_id: LosslessString::from("ses_rev_1"),
            seq: 1,
            type_: "session.revert.staged.1".into(),
            created: 1,
            data: JsonValue::Object(Default::default()),
        };
        evidence.observe(snap.projection_position().unwrap() + 1, &[], &[], &[event]);
        assert!(!s1.valid());
        assert!(s2.valid());
    }

    #[test]
    fn stale_seed_after_commit_does_not_regress_observed_or_skip_invalidation() {
        let store = test_store(90);
        let initial_pos = store.client().projection_position();
        let evidence = Evidence::default();

        // Commit happens after capturing initial_pos and observer delivers it first.
        store
            .submit(|tx| KvTable::put(tx, &kv("k", "v")))
            .unwrap()
            .wait()
            .unwrap();
        let after_pos = store.client().projection_position();
        assert_eq!(after_pos, initial_pos + 1);
        evidence.observe(after_pos, &[KvTable::NAME], &[], &[]);
        let snap_after = store.client().transcript_snapshot().unwrap();
        let first = evidence.source(&snap_after, test_scope("ses_seed", 10, 1));
        insert_answer(&first);

        // Late seed with stale initial_pos must be ignored.
        evidence.observe(initial_pos, &[], &[], &[]);
        assert!(evidence.observed(&snap_after));
        let reused = evidence.source(&snap_after, test_scope("ses_seed", 10, 1));
        assert!(Arc::ptr_eq(&first, &reused));
    }

    #[test]
    fn keyed_session_step_end_preserves_source_while_authority_events_invalidate() {
        let store = test_store(91);
        store
            .submit(|tx| SessionTable::put(tx, &test_session("ses_step_end")))
            .unwrap()
            .wait()
            .unwrap();
        let snap_base = store.client().transcript_snapshot().unwrap();
        let evidence = seeded_evidence(&snap_base);
        let scope = test_scope("ses_step_end", 10, 1);
        let first = evidence.source(&snap_base, scope.clone());
        insert_answer(&first);

        // Benign keyed SessionTable write (session.step.ended.1 updates time_active/cost/tokens).
        store
            .submit(|tx| SessionTable::put(tx, &test_session("ses_step_end")))
            .unwrap()
            .wait()
            .unwrap();
        let step_end = Event {
            id: "evt_step_end".into(),
            aggregate_id: LosslessString::from("ses_step_end"),
            seq: 1,
            type_: "session.step.ended.1".into(),
            created: 2,
            data: JsonValue::Object(Default::default()),
        };
        let owner_key = key(&LosslessString::from("ses_step_end"));
        let pos1 = store.client().projection_position();
        evidence.observe(
            pos1,
            &[SessionTable::NAME],
            &[(SessionTable::NAME, owner_key)],
            &[step_end],
        );
        let snap_after = store.client().transcript_snapshot().unwrap();
        assert!(evidence.observed(&snap_after));
        assert!(first.valid());
        let reused = evidence.source(&snap_after, scope.clone());
        assert!(Arc::ptr_eq(&first, &reused));

        // Authority/visibility/revert events on the same owner must invalidate.
        for event_type in [
            "session.revert.staged.1",
            "session.revert.cleared.1",
            "session.revert.committed.1",
            "session.agent.selected.1",
            "session.archived.2",
            "session.unarchived.2",
            "session.deleted.2",
            "session.moved.1",
        ] {
            let store = test_store(92);
            let snap = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap);
            let s_owner = evidence.source(&snap, test_scope("ses_auth_1", 10, 1));
            let s_other = evidence.source(&snap, test_scope("ses_auth_2", 10, 1));
            let event = Event {
                id: "evt_auth".into(),
                aggregate_id: LosslessString::from("ses_auth_1"),
                seq: 2,
                type_: event_type.into(),
                created: 3,
                data: JsonValue::Object(Default::default()),
            };
            evidence.observe(
                snap.projection_position().unwrap() + 1,
                &[SessionTable::NAME],
                &[(SessionTable::NAME, key(&LosslessString::from("ses_auth_1")))],
                &[event],
            );
            assert!(
                !s_owner.valid(),
                "{event_type} must invalidate owner Source"
            );
            assert!(s_other.valid(), "{event_type} must preserve other Source");
        }
    }

    #[test]
    fn unseeded_odd_pinned_undershoot_reconstructs_versions_from_deltas() {
        // Subcase A: untracked commits ([kv], [consumer_cursor]) while unseeded.
        {
            let store = test_store(93);
            let snap_base = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap_base);

            store
                .submit(|tx| KvTable::put(tx, &kv("unseeded-1", "a")))
                .unwrap()
                .wait()
                .unwrap();
            let pos1 = store.client().projection_position();
            evidence.observe(pos1, &[KvTable::NAME], &[], &[]);
            facts::ensure_consumer(&store.client(), "consumer-unseeded").unwrap();
            let pos2 = store.client().projection_position();
            evidence.observe(pos2, &[CursorTable::NAME], &[], &[]);

            let scope = test_scope("ses_ev_unseeded_under", 10, 1);
            let first = evidence.source(&snap_base, scope.clone());
            insert_answer(&first);
            assert!(
                evidence.observed(&snap_base),
                "unseeded odd_pinned undershoot across untracked commits must seed versions"
            );
            let reused = evidence.source(&snap_base, scope);
            assert!(Arc::ptr_eq(&first, &reused));
            assert_eq!(reused.progress.lock().unwrap().unwrap().scans, 1);
        }

        // Subcase B: tracked commit (MessageTable) while unseeded reconstructs exact post-commit versions.
        {
            let store = test_store(94);
            store
                .submit(|tx| SessionTable::put(tx, &test_session("ses_ev_unseeded_msg")))
                .unwrap()
                .wait()
                .unwrap();
            let snap_base = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap_base);
            let captured = Arc::new(Mutex::new(Vec::new()));
            let sink = Arc::clone(&captured);
            let _obs = store
                .client()
                .observe_projections(move |tables, keys, events, position| {
                    sink.lock().unwrap().push((
                        position,
                        tables.to_vec(),
                        keys.to_vec(),
                        events.to_vec(),
                    ));
                    true
                });

            store
                .submit(|tx| {
                    MessageTable::put(
                        tx,
                        &Message {
                            id: "msg_unseeded".into(),
                            session_id: "ses_ev_unseeded_msg".into(),
                            type_: "user".into(),
                            seq: 1,
                            time_created: 1,
                            time_updated: 1,
                            data: parse_json(r#"{"text":"new","time":{"created":1}}"#).unwrap(),
                        },
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
            for (pos, tables, keys, events) in captured.lock().unwrap().drain(..) {
                evidence.observe(pos, &tables, &keys, &events);
            }

            let _ = evidence.source(&snap_base, test_scope("ses_ev_unseeded_msg", 10, 1));
            assert!(
                !evidence.observed(&snap_base),
                "stale snapshot before reconstructed MessageTable commit must fail closed"
            );
            let snap_after = store.client().transcript_snapshot().unwrap();
            assert!(
                evidence.observed(&snap_after),
                "fresh snapshot matching reconstructed MessageTable version must pass observed()"
            );
        }

        // Subcase C: delta ring overflow while unseeded fails closed.
        {
            let store = test_store(95);
            let snap_base = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap_base);
            for i in 0..65 {
                let name = format!("overflow-{i}");
                store
                    .submit(move |tx| KvTable::put(tx, &kv(&name, "x")))
                    .unwrap()
                    .wait()
                    .unwrap();
                let pos = store.client().projection_position();
                evidence.observe(pos, &[KvTable::NAME], &[], &[]);
            }
            let _ = evidence.source(&snap_base, test_scope("ses_ev_overflow", 10, 1));
            assert!(
                !evidence.observed(&snap_base),
                "delta overflow must fail closed when unseeded"
            );
        }
    }

    #[test]
    fn unseeded_even_overshoot_promotes_pending_without_double_bump() {
        // Subcase A: untracked write overshoot while unseeded.
        {
            let store = test_store(96);
            let snap_base = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap_base);

            store
                .submit(|tx| KvTable::put(tx, &kv("pend-kv", "v")))
                .unwrap()
                .wait()
                .unwrap();
            let pos1 = store.client().projection_position();
            let snap_ahead = store.client().transcript_snapshot().unwrap();
            assert_eq!(snap_ahead.projection_position().unwrap(), pos1);

            let _ = evidence.source(&snap_ahead, test_scope("ses_ev_pend_kv", 10, 1));
            assert!(
                !evidence.observed(&snap_ahead),
                "unpublished overshoot must stay fail-closed before observe()"
            );
            evidence.observe(pos1, &[KvTable::NAME], &[], &[]);
            assert!(
                evidence.observed(&snap_ahead),
                "matching observe() must promote pending versions"
            );
        }

        // Subcase B: tracked MessageTable write overshoot while unseeded must invalidate and not double-bump.
        {
            let store = test_store(97);
            store
                .submit(|tx| SessionTable::put(tx, &test_session("ses_ev_pend_msg")))
                .unwrap()
                .wait()
                .unwrap();
            let snap_base = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap_base);
            let captured = Arc::new(Mutex::new(Vec::new()));
            let sink = Arc::clone(&captured);
            let _obs = store
                .client()
                .observe_projections(move |tables, keys, events, position| {
                    sink.lock().unwrap().push((
                        position,
                        tables.to_vec(),
                        keys.to_vec(),
                        events.to_vec(),
                    ));
                    true
                });

            store
                .submit(|tx| {
                    MessageTable::put(
                        tx,
                        &Message {
                            id: "msg_pend".into(),
                            session_id: "ses_ev_pend_msg".into(),
                            type_: "user".into(),
                            seq: 1,
                            time_created: 1,
                            time_updated: 1,
                            data: parse_json(r#"{"text":"pend","time":{"created":1}}"#).unwrap(),
                        },
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
            let snap_ahead = store.client().transcript_snapshot().unwrap();
            let source = evidence.source(&snap_ahead, test_scope("ses_ev_pend_msg", 10, 1));
            assert!(!evidence.observed(&snap_ahead));

            for (pos, tables, keys, events) in captured.lock().unwrap().drain(..) {
                evidence.observe(pos, &tables, &keys, &events);
            }
            assert!(
                !source.valid(),
                "tracked pending commit must invalidate the unseeded Source on observe()"
            );
            assert!(
                evidence.observed(&snap_ahead),
                "promoting pending versions must not double-bump MessageTable"
            );
        }

        // Subcase C: multi-write batch overshoot promotes only when observe() reaches pending position.
        {
            let store = test_store(98);
            store
                .submit(|tx| SessionTable::put(tx, &test_session("ses_ev_pend_batch")))
                .unwrap()
                .wait()
                .unwrap();
            let snap_base = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap_base);

            store
                .submit(|tx| KvTable::put(tx, &kv("b1", "1")))
                .unwrap()
                .wait()
                .unwrap();
            let pos1 = store.client().projection_position();
            store
                .submit(|tx| {
                    MessageTable::put(
                        tx,
                        &Message {
                            id: "msg_b2".into(),
                            session_id: "ses_ev_pend_batch".into(),
                            type_: "user".into(),
                            seq: 1,
                            time_created: 1,
                            time_updated: 1,
                            data: parse_json(r#"{"text":"b2","time":{"created":1}}"#).unwrap(),
                        },
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
            let pos2 = store.client().projection_position();
            store
                .submit(|tx| KvTable::put(tx, &kv("b3", "3")))
                .unwrap()
                .wait()
                .unwrap();
            let pos3 = store.client().projection_position();
            let snap_batch = store.client().transcript_snapshot().unwrap();
            assert_eq!(snap_batch.projection_position().unwrap(), pos3);

            let _ = evidence.source(&snap_batch, test_scope("ses_ev_pend_batch", 10, 1));
            evidence.observe(pos1, &[KvTable::NAME], &[], &[]);
            assert!(!evidence.observed(&snap_batch));
            evidence.observe(
                pos2,
                &[MessageTable::NAME],
                &[(
                    "session_message_session_seq_idx",
                    ycoding_store::tuple_key(&[
                        ycoding_store::KeyPart::String(&"ses_ev_pend_batch".into()),
                        ycoding_store::KeyPart::I64(1),
                    ]),
                )],
                &[],
            );
            assert!(!evidence.observed(&snap_batch));
            evidence.observe(pos3, &[KvTable::NAME], &[], &[]);
            assert!(evidence.observed(&snap_batch));
        }

        // Subcase D: gap matching pending promotes while invalidating entries; rollback clears pending.
        {
            let store = test_store(99);
            let snap_base = store.client().transcript_snapshot().unwrap();
            let evidence = seeded_evidence(&snap_base);
            let pos0 = snap_base.projection_position().unwrap();
            store
                .submit(|tx| KvTable::put(tx, &kv("g1", "1")))
                .unwrap()
                .wait()
                .unwrap();
            store
                .submit(|tx| KvTable::put(tx, &kv("g2", "2")))
                .unwrap()
                .wait()
                .unwrap();
            let pos2 = store.client().projection_position();
            assert_eq!(pos2, pos0 + 2);
            let snap_gap = store.client().transcript_snapshot().unwrap();
            let s = evidence.source(&snap_gap, test_scope("ses_ev_gap_pend", 10, 1));
            assert!(!evidence.observed(&snap_gap));
            evidence.observe(pos2, &[KvTable::NAME], &[], &[]);
            assert!(!s.valid(), "gap must still invalidate cached Source");
            assert!(
                evidence.observed(&snap_gap),
                "gap landing exactly on pending position must promote versions"
            );

            // Rollback clears pending and keeps observed() false.
            let store2 = test_store(100);
            let snap2_base = store2.client().transcript_snapshot().unwrap();
            let ev2 = seeded_evidence(&snap2_base);
            let pos2_0 = snap2_base.projection_position().unwrap();
            store2
                .submit(|tx| KvTable::put(tx, &kv("r1", "1")))
                .unwrap()
                .wait()
                .unwrap();
            let snap2_ahead = store2.client().transcript_snapshot().unwrap();
            let _ = ev2.source(&snap2_ahead, test_scope("ses_ev_rb", 10, 1));
            ev2.observe(pos2_0, &[KvTable::NAME], &[], &[]);
            assert!(!ev2.observed(&snap2_ahead));
        }
    }
}
