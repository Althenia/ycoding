use super::status::{Changes, finish, fold, with_instructions};
use crate::session::{
    context_manifest, key,
    read_pipeline::first_string,
    store::{Service, projection},
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    ops::Bound,
    sync::{Arc, Mutex, PoisonError},
};
use ycoding_schema::{
    LosslessString, instruction, session, session_message,
    session_skill_status::{Conflict, Info, State},
};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec,
    session::{
        DiagnosticMessage, DiagnosticMessageTable, ManifestTable, MessageTable, RevisionTable,
    },
    tuple_key,
};

const PAGE: usize = 128;
const MAX_SESSIONS: usize = 256;
pub(in crate::session) const INDEX: &str = "session_diagnostic_message_skill_idx";

pub(in crate::session) struct Prepared {
    statuses: Vec<Info>,
    pub(in crate::session) manifests: HashSet<LosslessString>,
}

impl Service {
    pub fn skills(
        &self,
        id: &session::Id,
        instruction_keys: &[instruction::Key],
    ) -> Result<Vec<Info>, Error> {
        let prepared = self.pipeline.skills(&self.client, id)?;
        Ok(with_instructions(
            prepared.statuses.clone(),
            instruction_keys,
        ))
    }
}

impl Prepared {
    pub(in crate::session) fn weight(&self) -> usize {
        size_of::<Self>()
            + self.statuses.capacity() * size_of::<Info>()
            + self
                .statuses
                .iter()
                .map(|status| {
                    status.id.heap_bytes()
                        + status.name.heap_bytes()
                        + status.activated_by.heap_bytes()
                        + status.activation_message_id.as_lossless().heap_bytes()
                        + status.content.heap_bytes()
                        + status.declarations.skills.capacity() * size_of::<LosslessString>()
                        + status
                            .declarations
                            .skills
                            .iter()
                            .map(LosslessString::heap_bytes)
                            .sum::<usize>()
                        + status.declarations.instructions.capacity()
                            * size_of::<instruction::Key>()
                        + status
                            .declarations
                            .instructions
                            .iter()
                            .map(|key| crate::instructions::key(key).heap_bytes())
                            .sum::<usize>()
                        + status.conflicts.capacity() * size_of::<Conflict>()
                        + status
                            .conflicts
                            .iter()
                            .map(|conflict| {
                                conflict.id.heap_bytes()
                                    + conflict.name.heap_bytes()
                                    + conflict.r#type.heap_bytes()
                            })
                            .sum::<usize>()
                        + match &status.state {
                            State::Active => 0,
                            State::Inactive { inactive_reason } => inactive_reason.heap_bytes(),
                        }
                })
                .sum::<usize>()
            + self.manifests.capacity() * size_of::<LosslessString>()
            + self
                .manifests
                .iter()
                .map(LosslessString::heap_bytes)
                .sum::<usize>()
    }

    pub(in crate::session) fn loader(
        client: &Client,
    ) -> impl Fn(&Snapshot, &session::Id) -> Result<Self, Error> + Send + Sync + 'static {
        static INDEXES: projection::Registry<Index> = projection::Registry::new();
        let projection = INDEXES.attach(client);
        move |snapshot, id| {
            let owner = id.as_lossless();
            let roster = match projection
                .read(|index| index.roster_for(snapshot, owner, projection.observed_position()))
            {
                Err(error) if crate::session::index::is_recovering(&error) => {
                    Arc::new(scan_session(snapshot, owner, None, None)?)
                }
                result => result?,
            };
            if let (Some(indexed), Some(read)) = (roster.position, snapshot.projection_position())
                && indexed > read
            {
                return Err(crate::session::index::recovering());
            }
            roster.hydrate(snapshot, owner)
        }
    }
}

#[derive(Clone)]
struct Winner {
    order: usize,
    holder: LosslessString,
    seq: i64,
    changed: i64,
    state: State,
}

#[derive(Clone, Default)]
struct Roster {
    winners: BTreeMap<LosslessString, Winner>,
    barrier: Option<(i64, &'static str)>,
    manifests: HashSet<LosslessString>,
    has_lineage: bool,
    invalid: Option<(LosslessString, i64)>,
    last: Vec<u8>,
    position: Option<u64>,
}

struct Change<'a> {
    roster: &'a mut Roster,
    seq: i64,
}

impl Changes for Change<'_> {
    fn upsert(&mut self, status: Info) {
        let order = self
            .roster
            .winners
            .get(&status.id)
            .map_or(self.roster.winners.len(), |old| old.order);
        self.roster.winners.insert(
            status.id,
            Winner {
                order,
                holder: status.activation_message_id.as_lossless().clone(),
                seq: self.seq,
                changed: self.seq,
                state: State::Active,
            },
        );
    }

    fn deactivate(&mut self, changes: Option<&[session_message::SkillDeactivation]>) {
        for change in changes.unwrap_or_default() {
            if let Some(winner) = self.roster.winners.get_mut(&change.skill) {
                winner.changed = self.seq;
                winner.state = State::Inactive {
                    inactive_reason: change.reason.clone(),
                };
            }
        }
    }

    fn deactivate_all(&mut self, reason: &'static str) {
        if self.roster.barrier.is_none_or(|(seq, previous)| {
            self.seq > seq || (self.seq == seq && previous != "compacted")
        }) {
            self.roster.barrier = Some((self.seq, reason));
        }
    }
}

const INVALID: Error = Error::Incompatible("inconsistent skill status projection");

fn message(
    snapshot: &Snapshot,
    owner: &LosslessString,
    id: &LosslessString,
    seq: i64,
) -> Result<session_message::Info, Error> {
    snapshot
        .get::<MessageTable>(&key(id))?
        .filter(|message| &message.session_id == owner && message.seq == seq)
        .ok_or(INVALID)?
        .info()
}

impl Roster {
    fn append(
        &mut self,
        snapshot: &Snapshot,
        row: DiagnosticMessage,
        link: impl FnOnce(LosslessString),
    ) -> Result<(), Error> {
        if self.invalid.is_some() {
            return Ok(());
        }
        let Some(info) = snapshot
            .get::<MessageTable>(&key(&row.id))?
            .filter(|message| message.session_id == row.session_id && message.seq == row.seq)
            .and_then(|message| message.info().ok())
        else {
            self.invalid = Some((row.id, row.seq));
            return Ok(());
        };
        let seq = match &info {
            session_message::Info::Compaction(session_message::Compaction::Completed(
                completed,
            )) => {
                self.has_lineage = true;
                compaction_anchor(snapshot, &row.session_id, completed, |digest| {
                    if self.manifests.insert(digest.clone()) {
                        link(digest);
                    }
                })?
            }
            _ => row.seq,
        };
        fold(&mut Change { roster: self, seq }, &info, |_| true);
        Ok(())
    }

    fn hydrate(&self, snapshot: &Snapshot, owner: &LosslessString) -> Result<Prepared, Error> {
        if let Some((id, seq)) = &self.invalid {
            message(snapshot, owner, id, *seq)?;
            return Err(INVALID);
        }
        let mut seen = HashSet::new();
        let mut statuses = vec![None; self.winners.len()];
        for winner in self.winners.values() {
            if !seen.insert(&winner.holder) {
                continue;
            }
            let row = message(snapshot, owner, &winner.holder, winner.seq)?;
            let mut activations = Vec::new();
            fold(&mut activations, &row, |_| true);
            for mut status in activations {
                let current = self.winners.get(&status.id).ok_or(INVALID)?;
                if current.seq != winner.seq {
                    continue;
                }
                status.state = match self.barrier {
                    Some((seq, reason)) if seq >= current.changed => State::Inactive {
                        inactive_reason: reason.into(),
                    },
                    _ => current.state.clone(),
                };
                statuses[current.order] = Some(status);
            }
        }
        let statuses = statuses
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or(INVALID)?;
        Ok(Prepared {
            statuses: finish(statuses, &[]),
            manifests: self.manifests.clone(),
        })
    }
}

#[derive(Clone, Default)]
struct RosterCache {
    epoch: u64,
    tick: u64,
    sessions: BTreeMap<LosslessString, (u64, Arc<Roster>)>,
    dependents: BTreeMap<LosslessString, HashSet<LosslessString>>,
}

impl RosterCache {
    fn remove_session(&mut self, owner: &LosslessString) {
        if let Some((_, old)) = self.sessions.remove(owner) {
            for digest in &old.manifests {
                if let Some(set) = self.dependents.get_mut(digest) {
                    set.remove(owner);
                    if set.is_empty() {
                        self.dependents.remove(digest);
                    }
                }
            }
        }
    }

    fn insert_session(&mut self, owner: LosslessString, roster: Arc<Roster>) {
        self.remove_session(&owner);
        for digest in &roster.manifests {
            self.dependents
                .entry(digest.clone())
                .or_default()
                .insert(owner.clone());
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        self.sessions.insert(owner, (tick, roster));
        if self.sessions.len() > MAX_SESSIONS
            && let Some(oldest) = self
                .sessions
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(owner, _)| owner.clone())
        {
            self.remove_session(&oldest);
        }
    }
}

#[derive(Default)]
struct Index {
    cache: Mutex<RosterCache>,
}

impl Clone for Index {
    fn clone(&self) -> Self {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        Self {
            cache: Mutex::new(cache.clone()),
        }
    }
}

fn scan_session(
    snapshot: &Snapshot,
    owner: &LosslessString,
    base: Option<&Roster>,
    start: Option<&[u8]>,
) -> Result<Roster, Error> {
    let mut roster = base.cloned().unwrap_or_default();
    let prefix = key(owner);
    let mut after = None;
    loop {
        let rows = snapshot.index_range::<DiagnosticMessageTable>(
            INDEX,
            IndexQuery {
                lower: start.map_or(Bound::Unbounded, Bound::Excluded),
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
            roster.position = snapshot.projection_position();
            roster.last = row.cursor.logical_key;
            roster.append(snapshot, row.record, |_| {})?;
        }
        if done {
            if roster.position.is_none() {
                roster.position = snapshot.projection_position();
            }
            return Ok(roster);
        }
    }
}

impl Index {
    fn roster_for(
        &self,
        snapshot: &Snapshot,
        owner: &LosslessString,
        observed: u64,
    ) -> Result<Arc<Roster>, Error> {
        let observed_current = snapshot.projection_position() == Some(observed);
        let start_epoch = {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.tick = cache.tick.wrapping_add(1);
            let tick = cache.tick;
            if observed_current && let Some((used, roster)) = cache.sessions.get_mut(owner) {
                *used = tick;
                return Ok(Arc::clone(roster));
            }
            cache.epoch
        };
        let roster = Arc::new(scan_session(snapshot, owner, None, None)?);
        if observed_current {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if cache.epoch == start_epoch {
                cache.insert_session(owner.clone(), Arc::clone(&roster));
            }
        }
        Ok(roster)
    }

    fn refresh(
        &self,
        snapshot: &Snapshot,
        owner: &LosslessString,
        first: Option<&[u8]>,
    ) -> Result<(), Error> {
        let existing = {
            let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache
                .sessions
                .get(owner)
                .map(|(_, roster)| Arc::clone(roster))
        };
        let Some(existing) = existing else {
            if first.is_some() {
                let roster = scan_session(snapshot, owner, None, None)?;
                self.cache
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert_session(owner.clone(), Arc::new(roster));
            }
            return Ok(());
        };
        if existing.position.is_some() && existing.position == snapshot.projection_position() {
            return Ok(());
        }
        let next = if first.is_some_and(|key| key > existing.last.as_slice()) {
            let start = existing.last.clone();
            scan_session(snapshot, owner, Some(&existing), Some(&start))?
        } else {
            scan_session(snapshot, owner, None, None)?
        };
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.sessions.contains_key(owner) {
            cache.insert_session(owner.clone(), Arc::new(next));
        }
        Ok(())
    }
}

impl projection::Index for Index {
    const PREPARE_DIAGNOSTICS: bool = true;
    const SOURCE: &'static str = DiagnosticMessageTable::NAME;
    const KEY: &'static str = INDEX;

    fn observes(tables: &[&str]) -> bool {
        [Self::SOURCE, RevisionTable::NAME, ManifestTable::NAME]
            .iter()
            .any(|table| tables.contains(table))
    }

    fn change_key<'a>(name: &str, key: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        let tag = match name {
            RevisionTable::NAME => 0,
            ManifestTable::NAME => 1,
            Self::KEY => 2,
            _ => return None,
        };
        Some(Cow::Owned([&[tag][..], key].concat()))
    }

    fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let mut index = Self::default();
        let cache = index
            .cache
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        for owner in projection::diagnostic_owners(snapshot, Self::KEY)?
            .into_iter()
            .take(MAX_SESSIONS)
        {
            cache.insert_session(
                owner.clone(),
                Arc::new(scan_session(snapshot, &owner, None, None)?),
            );
        }
        Ok(index)
    }

    fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error> {
        let (&tag, key) = key.split_first().ok_or(INVALID)?;
        let id = first_string(key).ok_or(INVALID)?;
        match tag {
            0 => {
                let has_lineage = {
                    let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
                    cache.epoch = cache.epoch.wrapping_add(1);
                    cache
                        .sessions
                        .get(&id)
                        .is_some_and(|(_, roster)| roster.has_lineage)
                };
                if has_lineage {
                    self.refresh(snapshot, &id, None)?;
                }
            }
            1 => {
                let owners = {
                    let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
                    cache.epoch = cache.epoch.wrapping_add(1);
                    cache.dependents.get(&id).cloned()
                };
                if let Some(owners) = owners {
                    for owner in owners {
                        self.refresh(snapshot, &owner, None)?;
                    }
                }
            }
            2 => {
                {
                    let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
                    cache.epoch = cache.epoch.wrapping_add(1);
                }
                self.refresh(snapshot, &id, Some(key))?;
            }
            _ => return Err(INVALID),
        }
        Ok(())
    }
}

fn compaction_anchor(
    snapshot: &Snapshot,
    id: &LosslessString,
    completed: &session_message::CompactionCompleted,
    link: impl FnOnce(LosslessString),
) -> Result<i64, Error> {
    let boundary = completed.boundary.seq.get();
    let revision_key = tuple_key(&[KeyPart::String(id), KeyPart::I64(completed.revision.get())]);
    let Some(digest) = snapshot
        .get::<RevisionTable>(&revision_key)?
        .and_then(|revision| revision.manifest_digest)
    else {
        return Ok(boundary);
    };
    link(digest.clone());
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

#[test]
fn a_late_snapshot_cannot_populate_a_newer_skill_cache() {
    use ycoding_store::{Metadata, Options, Store, native};
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([72; 16], 1),
    )
    .unwrap();
    let old = store.snapshot().unwrap();
    let observed = old.projection_position().unwrap() + 1;
    let index = Index::default();
    let owner = "ses_cold".into();
    let historical = index.roster_for(&old, &owner, observed).unwrap();
    assert_eq!(historical.position, old.projection_position());
    assert!(!index.cache.lock().unwrap().sessions.contains_key(&owner));
}
