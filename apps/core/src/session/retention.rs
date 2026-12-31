use super::{
    execution::interrupted, index::SessionIndex, key, orchestration::retirement, removal,
    review_fold, store::Service,
};
use crate::{resources::config::Configuration, skip};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::Arc,
};
use ycoding_schema::{JsonValue, LosslessString, session};
use ycoding_store::{
    Client, Error, IndexEntry, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    coordination::{self, GroupTable, MemberTable},
    resources,
    session::{
        EventTable, InstructionBlobTable, InstructionStateTable, PendingTable, SequenceTable,
        SessionTable, TaskTable, delete_aggregate,
    },
    tuple_key,
};

pub const DEFAULT_DAYS: i64 = 7;
const KEEP_DAYS: i64 = 36_500;
const DAY: i64 = 24 * 60 * 60 * 1000;
const PAGE: usize = 200;
const INSTRUCTION_CHUNK: usize = 500;
const INSTRUCTIONS_UPDATED: &str = "session.instructions.updated.2";
const FORKED: &str = "session.forked.2";
const STAGE: &str = "session retention";

type SweepCandidates = (
    Vec<session::Id>,
    BTreeMap<LosslessString, Vec<LosslessString>>,
    BTreeMap<LosslessString, BTreeSet<LosslessString>>,
);

#[derive(Debug, Default)]
pub struct Sweep {
    pub deleted: usize,
    pub failures: Vec<(session::Id, Error)>,
}

#[derive(Debug, Default)]
pub struct Removal {
    pub members: Vec<session::Id>,
    pub instructions: BTreeSet<LosslessString>,
}

pub fn days(configuration: &Configuration) -> i64 {
    if configuration.left_out() {
        return KEEP_DAYS;
    }
    let Some(JsonValue::Object(retention)) = configuration.latest("session_retention") else {
        return DEFAULT_DAYS;
    };
    match retention.get(&"days".into()) {
        Some(JsonValue::Number(days)) => *days as i64,
        _ => DEFAULT_DAYS,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub days: i64,
    pub records_days: i64,
    pub usage_days: i64,
    pub latency_days: i64,
    pub incident_days: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            days: DEFAULT_DAYS,
            records_days: DEFAULT_DAYS,
            usage_days: 30,
            latency_days: 30,
            incident_days: 30,
        }
    }
}

pub fn settings(configuration: &Configuration) -> Settings {
    if configuration.left_out() {
        return Settings {
            days: KEEP_DAYS,
            records_days: KEEP_DAYS,
            usage_days: KEEP_DAYS,
            latency_days: KEEP_DAYS,
            incident_days: KEEP_DAYS,
        };
    }
    let defaults = Settings::default();
    Settings {
        days: configured(configuration, "session_retention", "days").unwrap_or(defaults.days),
        records_days: configured(configuration, "session_retention", "records_days")
            .unwrap_or(defaults.records_days),
        usage_days: configured(configuration, "analytics_retention", "usage_days")
            .unwrap_or(defaults.usage_days),
        latency_days: configured(configuration, "analytics_retention", "latency_days")
            .unwrap_or(defaults.latency_days),
        incident_days: configured(configuration, "analytics_retention", "incident_days")
            .unwrap_or(defaults.incident_days),
    }
}

fn configured(configuration: &Configuration, section: &str, key: &str) -> Option<i64> {
    configuration
        .values(section)
        .rev()
        .find_map(|value| match value {
            JsonValue::Object(fields) => match fields.get(&key.into()) {
                Some(JsonValue::Number(days)) => Some(*days as i64),
                _ => None,
            },
            _ => None,
        })
}

impl Service {
    pub async fn retain<F>(&self, now: i64, days: i64, active: F) -> Result<Sweep, Error>
    where
        F: Fn() -> Vec<session::Id> + Clone + Send + 'static,
    {
        let cutoff = now.saturating_sub(days.saturating_mul(DAY));
        let mut sweep = Sweep::default();
        let mut instructions = BTreeSet::new();
        let Some(needed) = self.fork_sources_of_unreadable_sessions().await? else {
            return Ok(sweep);
        };
        if let Ok(initial) = self.index.snapshot() {
            let roots = initial
                .idle_roots_before(cutoff)
                .into_iter()
                .map(|id| session::Id::new(id).map_err(|error| Error::Record(Box::new(error))))
                .collect::<Result<Vec<_>, _>>()?;
            for root in roots {
                if let Ok(snap) = self.index.snapshot() {
                    let family = snap.family_members(root.as_lossless());
                    if !family.is_empty() && snap.has_external_fork(&family) {
                        continue;
                    }
                }
                match self
                    .remove_family(&root, now, cutoff, active.clone(), needed.clone())
                    .await
                {
                    Ok(removal) => {
                        sweep.deleted += removal.members.len();
                        instructions.extend(removal.instructions);
                    }
                    Err(error) => skipped(&mut sweep, root, error)?,
                }
            }
        } else {
            let client = self.client.clone();
            let (roots, children, mut forks) =
                crate::exec::spawn_blocking(move || sweep_candidates(&client, cutoff))
                    .await
                    .map_err(|_| Error::WriterPanicked)??;
            for root in roots {
                if has_external_fork(root.as_lossless(), &children, &forks) {
                    continue;
                }
                match self
                    .remove_family(&root, now, cutoff, active.clone(), needed.clone())
                    .await
                {
                    Ok(removal) => {
                        for member in &removal.members {
                            for targets in forks.values_mut() {
                                targets.remove(member.as_lossless());
                            }
                        }
                        sweep.deleted += removal.members.len();
                        instructions.extend(removal.instructions);
                    }
                    Err(error) => skipped(&mut sweep, root, error)?,
                }
            }
        }
        self.retain_children(now, cutoff, active, &needed, &mut sweep, &mut instructions)
            .await?;
        if sweep.deleted > 0 {
            match self.remove_unreferenced_instructions(instructions).await {
                Ok(()) => {}
                Err(error) if error.stops_start() => return Err(error),
                Err(_) => skip::report(STAGE, "instructions", skip::UNREADABLE),
            }
        }
        Ok(sweep)
    }

    async fn retain_children<F>(
        &self,
        now: i64,
        cutoff: i64,
        active: F,
        needed: &BTreeSet<LosslessString>,
        sweep: &mut Sweep,
        instructions: &mut BTreeSet<LosslessString>,
    ) -> Result<(), Error>
    where
        F: Fn() -> Vec<session::Id> + Clone + Send + 'static,
    {
        let sessions = self.clone();
        let candidates = crate::exec::spawn_blocking(move || {
            let mut snapshot = sessions.client.snapshot()?;
            let mut cursor = sessions
                .index
                .retention_cursor
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let page = skip::page::<TaskTable>(&snapshot, cursor.as_deref(), PAGE, STAGE)?;
            *cursor = page.next;
            drop(cursor);
            let mut candidates = Vec::new();
            for task in page.records {
                if task.time_updated >= cutoff
                    || !matches!(
                        task.state.as_str(),
                        Some("completed" | "failed" | "cancelled")
                    )
                {
                    continue;
                }
                let Ok(parent) = session::Id::new(task.parent_id.clone()) else {
                    continue;
                };
                if let Some(target) = skip::usable(
                    retirement::Target::from_row(&mut snapshot, &task),
                    STAGE,
                    &skip::item(&key(&task.session_id)),
                    skip::UNUSABLE,
                )? {
                    candidates.push((parent, target));
                }
            }
            Ok::<_, Error>(candidates)
        })
        .await
        .map_err(|_| Error::WriterPanicked)??;
        let mut ready = false;
        for (parent, target) in candidates {
            let child = target.child_id.clone();
            if needed.contains(child.as_lossless()) {
                continue;
            }
            let result = async {
                let sessions = self.clone();
                let running = active.clone();
                let candidate = crate::exec::spawn_blocking(move || {
                    let mut snapshot = sessions.client.snapshot()?;
                    let proof = retirement::Proof::read(&snapshot);
                    let index = sessions.index_snapshot()?;
                    if running().contains(&target.child_id)
                        || retirement::protection(
                            &mut snapshot,
                            &sessions,
                            &index,
                            &parent,
                            &target,
                            Some(cutoff),
                            false,
                        )?
                        .is_some()
                    {
                        return Ok::<_, Error>(None);
                    }
                    Ok(Some((parent, target, proof)))
                })
                .await
                .map_err(|_| Error::WriterPanicked)??;
                let Some((parent, target, proof)) = candidate else {
                    return Ok(None);
                };
                if !ready {
                    ready = self.prepare_history_pruning(now).await?;
                    if !ready {
                        return Ok(None);
                    }
                }
                let Some(permit) = retirement::Permit::acquire(self, &child) else {
                    return Ok(None);
                };
                let sessions = self.clone();
                let running = active.clone();
                let removed = self
                    .client
                    .submit_reclaim(move |tx| {
                        let index = sessions.index_snapshot()?;
                        if running().contains(&target.child_id)
                            || !proof.current(tx, &sessions, &index)?
                            || retirement::protection(
                                tx,
                                &sessions,
                                &index,
                                &parent,
                                &target,
                                Some(cutoff),
                                true,
                            )?
                            .is_some()
                        {
                            return Ok(None);
                        }
                        let id = target.child_id.as_lossless();
                        let hashes = instruction_hashes(tx, std::slice::from_ref(id))?;
                        retirement::delete(tx, &parent, &target, now)?;
                        delete_aggregate(tx, id)?;
                        Ok(Some(hashes))
                    })?
                    .await?;
                if removed.is_some() {
                    permit.retire();
                    super::autonomy::release_removed(
                        &self.client,
                        std::slice::from_ref(child.as_lossless()),
                    )
                    .await;
                    removal::finish(&self.client).await;
                }
                Ok(removed)
            }
            .await;
            match result {
                Ok(Some(hashes)) => {
                    sweep.deleted += 1;
                    instructions.extend(hashes);
                }
                Ok(None) => {}
                Err(error) => skipped(sweep, child, error)?,
            }
        }
        Ok(())
    }

    pub fn idle_roots(&self, cutoff: i64) -> Result<Vec<session::Id>, Error> {
        if let Ok(snapshot) = self.index.snapshot() {
            return snapshot
                .idle_roots_before(cutoff)
                .into_iter()
                .map(|id| session::Id::new(id).map_err(|error| Error::Record(Box::new(error))))
                .collect();
        }
        let snapshot = self.client.snapshot()?;
        let mut roots = skip::all::<SessionTable>(&snapshot, STAGE)?
            .into_iter()
            .filter(|row| row.parent_id.is_none() && row.time_updated < cutoff)
            .map(|row| (row.time_updated, row.id))
            .collect::<Vec<_>>();
        roots.sort();
        roots
            .into_iter()
            .map(|(_, id)| session::Id::new(id).map_err(|error| Error::Record(Box::new(error))))
            .collect()
    }

    pub async fn remove_idle<F>(
        &self,
        root: &session::Id,
        now: i64,
        cutoff: i64,
        active: F,
    ) -> Result<Removal, Error>
    where
        F: Fn() -> Vec<session::Id> + Send + 'static,
    {
        let Some(needed) = self.fork_sources_of_unreadable_sessions().await? else {
            return Ok(Removal::default());
        };
        self.remove_family(root, now, cutoff, active, needed).await
    }

    async fn fork_sources_of_unreadable_sessions(
        &self,
    ) -> Result<Option<Arc<BTreeSet<LosslessString>>>, Error> {
        let client = self.client.clone();
        crate::exec::spawn_blocking(move || unreadable_fork_sources(&client))
            .await
            .map_err(|_| Error::WriterPanicked)?
            .map(|sources| sources.map(Arc::new))
    }

    async fn remove_family<F>(
        &self,
        root: &session::Id,
        now: i64,
        cutoff: i64,
        active: F,
        needed: Arc<BTreeSet<LosslessString>>,
    ) -> Result<Removal, Error>
    where
        F: Fn() -> Vec<session::Id> + Send + 'static,
    {
        let root = root.as_lossless().clone();
        let candidate = root.clone();
        let client = self.client.clone();
        let precheck_index = Arc::clone(&self.index);
        let write_index = Arc::clone(&self.index);
        let tables = client.catalog().tables();
        let has_coordination = coordination::TABLES
            .iter()
            .all(|table| tables.contains(table));
        let writer = self.client.clone();
        let (eligible, active) = crate::exec::spawn_blocking(move || {
            let mut snapshot = client.snapshot()?;
            let eligible = eligible_family(
                &mut snapshot,
                &client,
                Some(&precheck_index),
                &candidate,
                cutoff,
                &active,
                has_coordination,
            )?
            .is_some_and(|family| !family.iter().any(|member| needed.contains(member)));
            Ok::<_, Error>((eligible, active))
        })
        .await
        .map_err(|_| Error::WriterPanicked)??;
        if !eligible || !self.prepare_history_pruning(now).await? {
            return Ok(Removal::default());
        }
        let (family, instructions) = self
            .client
            .submit_reclaim(move |tx| {
                let Some(family) = eligible_family(
                    tx,
                    &writer,
                    Some(&write_index),
                    &root,
                    cutoff,
                    &active,
                    has_coordination,
                )?
                else {
                    return Ok((Vec::new(), BTreeSet::new()));
                };
                let instructions = instruction_hashes(tx, &family)?;
                removal::delete(tx, &family, now)?;
                for member in &family {
                    delete_aggregate(tx, member)?;
                }
                Ok((family, instructions))
            })?
            .await?;
        removal::finish(&self.client).await;
        Ok(Removal {
            members: family
                .into_iter()
                .map(|member| {
                    session::Id::new(member).map_err(|error| Error::Record(Box::new(error)))
                })
                .collect::<Result<_, _>>()?,
            instructions,
        })
    }

    async fn remove_unreferenced_instructions(
        &self,
        hashes: BTreeSet<LosslessString>,
    ) -> Result<(), Error> {
        let hashes: Vec<_> = hashes.into_iter().collect();
        for chunk in hashes.chunks(INSTRUCTION_CHUNK) {
            let chunk = chunk.to_vec();
            self.client
                .submit_reclaim(move |tx| {
                    let referenced = referenced_instructions(tx)?;
                    for hash in chunk.iter().filter(|hash| !referenced.contains(*hash)) {
                        tx.delete::<InstructionBlobTable>(&key(hash))?;
                    }
                    Ok(())
                })?
                .await?;
        }
        Ok(())
    }
}

pub(super) trait ReadStore {
    fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error>;
    fn index_range<T: TableSpec>(
        &mut self,
        index: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<IndexEntry<T::Record>>, Error>;
    fn execution_open(&mut self, id: &LosslessString) -> Result<bool, Error>;
    fn requires_repair(&mut self, id: &LosslessString) -> Result<bool, Error>;
    fn review_revision(&mut self, id: &LosslessString) -> Result<i64, Error>;
    fn reverted_after(&mut self, id: &session::Id, seq: i64) -> Result<bool, Error>;
    fn has_prefix(&mut self, prefix: &LosslessString) -> Result<bool, Error>;
    fn family(&mut self, root: &LosslessString) -> Result<Vec<LosslessString>, Error>;
}

impl ReadStore for Write<'_> {
    fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error> {
        Write::get::<T>(self, key)
    }

    fn index_range<T: TableSpec>(
        &mut self,
        index: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<IndexEntry<T::Record>>, Error> {
        Write::index_range::<T>(self, index, query)
    }

    fn execution_open(&mut self, id: &LosslessString) -> Result<bool, Error> {
        interrupted::open(self, id)
    }

    fn requires_repair(&mut self, id: &LosslessString) -> Result<bool, Error> {
        interrupted::requires_repair_in(self, id)
    }

    fn review_revision(&mut self, id: &LosslessString) -> Result<i64, Error> {
        review_fold::latest_in(self, id)
    }

    fn reverted_after(&mut self, id: &session::Id, seq: i64) -> Result<bool, Error> {
        super::revert::committed_after_in(self, id, seq)
    }

    fn has_prefix(&mut self, prefix: &LosslessString) -> Result<bool, Error> {
        Ok(resources::first_kv(self, prefix)?.is_some())
    }

    fn family(&mut self, root: &LosslessString) -> Result<Vec<LosslessString>, Error> {
        removal::family(self, root)
    }
}

impl ReadStore for Snapshot {
    fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error> {
        Snapshot::get::<T>(self, key)
    }

    fn index_range<T: TableSpec>(
        &mut self,
        index: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<IndexEntry<T::Record>>, Error> {
        Snapshot::index_range::<T>(self, index, query)
    }

    fn execution_open(&mut self, id: &LosslessString) -> Result<bool, Error> {
        Ok(interrupted::open_in_snapshot(self, id)?.is_some())
    }

    fn requires_repair(&mut self, id: &LosslessString) -> Result<bool, Error> {
        interrupted::requires_repair(self, id)
    }

    fn review_revision(&mut self, id: &LosslessString) -> Result<i64, Error> {
        review_fold::latest_at(self, id)
    }

    fn reverted_after(&mut self, id: &session::Id, seq: i64) -> Result<bool, Error> {
        super::revert::committed_after(self, id, seq)
    }

    fn has_prefix(&mut self, prefix: &LosslessString) -> Result<bool, Error> {
        Ok(self
            .scan::<resources::KvTable>(Bound::Included(&key(prefix)), Bound::Unbounded, 1)?
            .first()
            .is_some_and(|row| {
                row.key
                    .code_units()
                    .take(prefix.len())
                    .eq(prefix.code_units())
            }))
    }

    fn family(&mut self, root: &LosslessString) -> Result<Vec<LosslessString>, Error> {
        removal::family_in_snapshot(self, root)
    }
}

fn skipped(sweep: &mut Sweep, root: session::Id, error: Error) -> Result<(), Error> {
    if error.stops_start() {
        return Err(error);
    }
    skip::report(
        STAGE,
        root.as_lossless().as_str().unwrap_or("unknown"),
        skip::UNREADABLE,
    );
    sweep.failures.push((root, error));
    Ok(())
}

fn unreadable_fork_sources(client: &Client) -> Result<Option<BTreeSet<LosslessString>>, Error> {
    let snapshot = client.snapshot()?;
    let mut sources = BTreeSet::new();
    let mut after: Option<Vec<u8>> = None;
    loop {
        let page = snapshot.scan_each::<SessionTable>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            PAGE,
        )?;
        let Some((last, _)) = page.last() else {
            return Ok(Some(sources));
        };
        after = Some(last.clone());
        for (session, record) in page {
            if record.is_ok() {
                continue;
            }
            skip::report(STAGE, &skip::item(&session), skip::UNREADABLE);
            let mut prefix = session;
            prefix.extend(key(&FORKED.into()));
            for (_, event) in snapshot.index_range_each::<EventTable>(
                "event_aggregate_type_seq_idx",
                prefixed(&prefix, PAGE),
            )? {
                let Ok(event) = event else {
                    return Ok(None);
                };
                if let JsonValue::Object(data) = &event.data
                    && let Some(JsonValue::String(source)) = data.get(&"parentID".into())
                {
                    sources.insert(source.clone());
                }
            }
        }
    }
}

fn sweep_candidates(client: &Client, cutoff: i64) -> Result<SweepCandidates, Error> {
    let snapshot = client.snapshot()?;
    let mut roots = Vec::new();
    let mut children: BTreeMap<LosslessString, Vec<LosslessString>> = BTreeMap::new();
    let mut forks: BTreeMap<LosslessString, BTreeSet<LosslessString>> = BTreeMap::new();
    for row in skip::all::<SessionTable>(&snapshot, STAGE)? {
        if let Some(parent_id) = row.parent_id {
            children.entry(parent_id).or_default().push(row.id.clone());
        } else if row.time_updated < cutoff {
            roots.push((row.time_updated, row.id.clone()));
        }
        if let Some(source) = row.fork_session_id {
            forks.entry(source).or_default().insert(row.id);
        }
    }
    roots.sort();
    let roots = roots
        .into_iter()
        .map(|(_, id)| session::Id::new(id).map_err(|error| Error::Record(Box::new(error))))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((roots, children, forks))
}

fn eligible_family<R: ReadStore + ?Sized>(
    store: &mut R,
    client: &Client,
    index: Option<&SessionIndex>,
    root: &LosslessString,
    cutoff: i64,
    active: impl FnOnce() -> Vec<session::Id>,
    has_coordination: bool,
) -> Result<Option<Vec<LosslessString>>, Error> {
    let root_key = key(root);
    let Some(row) = store.get::<SessionTable>(&root_key)? else {
        return Ok(None);
    };
    if row.parent_id.is_some() || (has_coordination && project_work_open(store, &root_key)?) {
        return Ok(None);
    }
    let family = store.family(root)?;
    Ok((!exempt(store, client, index, &family, cutoff, &active())?).then_some(family))
}

fn project_work_open<R: ReadStore + ?Sized>(store: &mut R, root: &[u8]) -> Result<bool, Error> {
    let group = if let Some(master) = store
        .index_range::<GroupTable>("coordination_group_master_idx", prefixed(root, 1))?
        .pop()
    {
        master.record.id
    } else if let Some(member) = store
        .index_range::<MemberTable>("coordination_member_session_idx", prefixed(root, 1))?
        .pop()
    {
        member.record.group_id
    } else {
        return Ok(false);
    };
    let Some(work) = store.get::<resources::KvTable>(&crate::coordination::work_key(&group))?
    else {
        return Ok(false);
    };
    let JsonValue::Object(fields) = work.value.value() else {
        return Ok(false);
    };
    Ok(fields.get(&"open".into()) == Some(&JsonValue::Bool(true)))
}

fn exempt<R: ReadStore + ?Sized>(
    store: &mut R,
    client: &Client,
    index: Option<&SessionIndex>,
    family: &[LosslessString],
    cutoff: i64,
    active: &[session::Id],
) -> Result<bool, Error> {
    let members: BTreeSet<&LosslessString> = family.iter().collect();
    if active.iter().any(|id| members.contains(id.as_lossless())) {
        return Ok(true);
    }
    for member in family {
        let Some(row) = store.get::<SessionTable>(&key(member))? else {
            return Ok(true);
        };
        if store.get::<TaskTable>(&key(member))?.is_some()
            || !store
                .index_range::<TaskTable>(
                    "session_task_parent_state_updated_idx",
                    prefixed(&key(member), 1),
                )?
                .is_empty()
            || row.time_updated.max(row.time_active.unwrap_or(0)) >= cutoff
            || row.time_pinned.is_some()
            || row.time_suspended.is_some()
            || goal_active(row.autonomy.as_ref())
            || store.execution_open(member)?
        {
            return Ok(true);
        }
        if !store
            .index_range::<PendingTable>(
                "session_pending_session_admitted_seq_idx",
                prefixed(&key(member), 1),
            )?
            .is_empty()
        {
            return Ok(true);
        }
    }
    if let Some(snapshot) = index.and_then(|index| index.snapshot().ok()) {
        return Ok(snapshot.has_external_fork(family));
    }
    Ok(skip::all::<SessionTable>(&client.snapshot()?, STAGE)?
        .iter()
        .any(|row| {
            row.fork_session_id
                .as_ref()
                .is_some_and(|source| members.contains(source))
                && !members.contains(&row.id)
        }))
}

pub(super) fn goal_active(autonomy: Option<&JsonValue>) -> bool {
    let Some(JsonValue::Object(autonomy)) = autonomy else {
        return false;
    };
    let Some(JsonValue::Object(goal)) = autonomy.get(&"goal".into()) else {
        return false;
    };
    goal.get(&"status".into()) == Some(&JsonValue::String("active".into()))
}

fn has_external_fork(
    root: &LosslessString,
    children: &BTreeMap<LosslessString, Vec<LosslessString>>,
    forks: &BTreeMap<LosslessString, BTreeSet<LosslessString>>,
) -> bool {
    let mut members = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if members.insert(id)
            && let Some(kids) = children.get(id)
        {
            stack.extend(kids.iter());
        }
    }
    members.iter().any(|member| {
        forks.get(*member).is_some_and(|targets| {
            targets
                .iter()
                .any(|fork_child| !members.contains(fork_child))
        })
    })
}

fn instruction_hashes(
    tx: &mut Write<'_>,
    family: &[LosslessString],
) -> Result<BTreeSet<LosslessString>, Error> {
    let mut hashes = BTreeSet::new();
    for member in family {
        instruction_references(tx, member, &mut hashes)?;
    }
    Ok(hashes)
}

fn referenced_instructions(tx: &mut Write<'_>) -> Result<BTreeSet<LosslessString>, Error> {
    let mut hashes = BTreeSet::new();
    let mut after: Option<Vec<u8>> = None;
    loop {
        let page = tx.scan::<SequenceTable>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            PAGE,
        )?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(SequenceTable::primary_key(last));
        for sequence in page {
            event_instructions(tx, &sequence.aggregate_id, &mut hashes)?;
        }
    }
    let mut after: Option<Vec<u8>> = None;
    loop {
        let page = tx.scan::<InstructionStateTable>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            PAGE,
        )?;
        let Some(last) = page.last() else {
            return Ok(hashes);
        };
        after = Some(InstructionStateTable::primary_key(last));
        for state in page {
            hashes.extend(values(state.initial_values.value()));
            hashes.extend(values(state.current_values.value()));
        }
    }
}

fn instruction_references(
    tx: &mut Write<'_>,
    session: &LosslessString,
    hashes: &mut BTreeSet<LosslessString>,
) -> Result<(), Error> {
    event_instructions(tx, session, hashes)?;
    if let Some(state) = tx.get::<InstructionStateTable>(&key(session))? {
        hashes.extend(values(state.initial_values.value()));
        hashes.extend(values(state.current_values.value()));
    }
    Ok(())
}

fn event_instructions(
    tx: &mut Write<'_>,
    aggregate: &LosslessString,
    hashes: &mut BTreeSet<LosslessString>,
) -> Result<(), Error> {
    let prefix = tuple_key(&[
        KeyPart::String(aggregate),
        KeyPart::String(&INSTRUCTIONS_UPDATED.into()),
    ]);
    let mut after = None;
    loop {
        let page = tx.index_range::<EventTable>(
            "event_aggregate_type_seq_idx",
            IndexQuery {
                after: after.as_ref(),
                ..prefixed(&prefix, PAGE)
            },
        )?;
        let Some(last) = page.last() else {
            return Ok(());
        };
        after = Some(last.cursor.clone());
        for entry in page {
            if let JsonValue::Object(data) = &entry.record.data
                && let Some(delta) = data.get(&"delta".into())
            {
                hashes.extend(values(delta).filter(|hash| hash.as_str() != Some("removed")));
            }
        }
    }
}

fn values(value: &JsonValue) -> impl Iterator<Item = LosslessString> + '_ {
    let entries = match value {
        JsonValue::Object(entries) => Some(entries.iter()),
        _ => None,
    };
    entries
        .into_iter()
        .flatten()
        .filter_map(|(_, value)| match value {
            JsonValue::String(hash) => Some(hash.clone()),
            _ => None,
        })
}

pub(super) fn prefixed(prefix: &[u8], limit: usize) -> IndexQuery<'_> {
    IndexQuery {
        lower: Bound::Unbounded,
        upper: Bound::Unbounded,
        prefix: Some(prefix),
        order: IndexOrder::Ascending,
        after: None,
        limit,
    }
}
