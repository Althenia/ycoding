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
};
use ycoding_schema::{
    DomainEncode, LosslessString, instruction, session, session_message,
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
                        + status.declarations.encode().heap_bytes()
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
            projection.await_observed(snapshot)?;
            projection.read(|index| {
                let owner = id.as_lossless();
                let Some(roster) = index.sessions.get(owner) else {
                    return Ok(Self {
                        statuses: Vec::new(),
                        manifests: HashSet::new(),
                    });
                };
                if let (Some(indexed), Some(read)) =
                    (roster.position, snapshot.projection_position())
                    && indexed > read
                {
                    return Err(crate::session::index::recovering());
                }
                roster.hydrate(snapshot, owner)
            })
        }
    }
}

struct Winner {
    order: usize,
    holder: LosslessString,
    seq: i64,
    changed: i64,
    state: State,
}

#[derive(Default)]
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
        let Ok(info) = message(snapshot, &row.session_id, &row.id, row.seq) else {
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

#[derive(Default)]
struct Index {
    sessions: BTreeMap<LosslessString, Roster>,
    dependents: BTreeMap<LosslessString, HashSet<LosslessString>>,
}

impl Index {
    fn scan(
        &mut self,
        snapshot: &Snapshot,
        owner: Option<&LosslessString>,
        start: Option<&[u8]>,
    ) -> Result<(), Error> {
        let prefix = owner.map(key);
        let mut after = None;
        loop {
            let rows = snapshot.index_range::<DiagnosticMessageTable>(
                INDEX,
                IndexQuery {
                    lower: start.map_or(Bound::Unbounded, Bound::Excluded),
                    upper: Bound::Unbounded,
                    prefix: prefix.as_deref(),
                    order: IndexOrder::Ascending,
                    after: after.as_ref(),
                    limit: PAGE,
                },
            )?;
            let done = rows.len() < PAGE;
            after = rows.last().map(|row| row.cursor.clone());
            for row in rows {
                let owner = row.record.session_id.clone();
                let roster = self.sessions.entry(owner.clone()).or_default();
                roster.position = snapshot.projection_position();
                roster.last = row.cursor.logical_key;
                roster.append(snapshot, row.record, |digest| {
                    self.dependents.entry(digest).or_default().insert(owner);
                })?;
            }
            if done {
                return Ok(());
            }
        }
    }

    fn refresh(
        &mut self,
        snapshot: &Snapshot,
        owner: &LosslessString,
        first: Option<&[u8]>,
    ) -> Result<(), Error> {
        if let Some(roster) = self.sessions.get(owner) {
            if roster.position.is_some() && roster.position == snapshot.projection_position() {
                return Ok(());
            }
            if first.is_some_and(|key| key > roster.last.as_slice()) {
                let start = roster.last.clone();
                return self.scan(snapshot, Some(owner), Some(&start));
            }
        }
        if let Some(old) = self.sessions.remove(owner) {
            for digest in old.manifests {
                if let Some(set) = self.dependents.get_mut(&digest) {
                    set.remove(owner);
                    if set.is_empty() {
                        self.dependents.remove(&digest);
                    }
                }
            }
        }
        self.scan(snapshot, Some(owner), None)
    }
}

impl projection::Index for Index {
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
        index.scan(snapshot, None, None)?;
        Ok(index)
    }

    fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error> {
        let (&tag, key) = key.split_first().ok_or(INVALID)?;
        let id = first_string(key).ok_or(INVALID)?;
        match tag {
            0 => {
                if self.sessions.get(&id).is_some_and(|s| s.has_lineage) {
                    self.refresh(snapshot, &id, None)?;
                }
            }
            1 => {
                if let Some(owners) = self.dependents.get(&id).cloned() {
                    for owner in owners {
                        self.refresh(snapshot, &owner, None)?;
                    }
                }
            }
            2 => self.refresh(snapshot, &id, Some(key))?,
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
