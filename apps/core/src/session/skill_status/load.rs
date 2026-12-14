use super::status::{finish, fold, with_instructions};
use crate::session::{
    context_manifest, key,
    read_pipeline::first_string,
    store::{Service, projection},
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    ops::Bound,
    sync::Arc,
};
use ycoding_schema::{
    LosslessString, instruction, session, session_message,
    session_skill_status::{Conflict, Info, State},
};
use ycoding_store::{
    Client, Error, IndexOrder, KeyPart, Snapshot, TableSpec,
    session::{
        DiagnosticMessageTable, ManifestTable, MessageTable, RevisionTable,
        diagnostics::{Skill, SkillTable},
    },
    tuple_key,
};

const BOOTSTRAP_LIMIT: usize = 16;
const MAX_WINNERS: usize = 128;
const MAX_SESSIONS: usize = 256;
pub(in crate::session) const INDEX: &str = "session_diagnostic_message_skill_idx";

pub(in crate::session) struct Prepared {
    statuses: Vec<Info>,
    pub(in crate::session) manifests: HashSet<LosslessString>,
}

static INDEXES: projection::Registry<Index> = projection::Registry::new();

impl Service {
    pub async fn skills_async(
        &self,
        id: &session::Id,
        instruction_keys: &[instruction::Key],
    ) -> Result<Vec<Info>, Error> {
        INDEXES.attach(&self.client).ready().await?;
        let service = self.clone();
        let id = id.clone();
        let keys = instruction_keys.to_vec();
        crate::session::read_pipeline::read_rows(move || service.skills(&id, &keys)).await
    }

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
        let projection = INDEXES.attach(client);
        move |snapshot, id| {
            let owner = id.as_lossless();
            let observed = projection.observed_position();
            let roster = match projection.read(|index| index.roster_for(snapshot, owner, observed))
            {
                Err(error) if crate::session::index::is_recovering(&error) => {
                    current(snapshot, owner)?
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
    position: Option<u64>,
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

fn scan_session(
    snapshot: &Snapshot,
    owner: &LosslessString,
    limit: usize,
) -> Result<Option<Roster>, Error> {
    let mut roster = Roster {
        position: snapshot.projection_position(),
        ..Roster::default()
    };
    let prefix = |kind| tuple_key(&[KeyPart::String(owner), KeyPart::I64(kind)]);
    let end = |mut key: Vec<u8>| {
        key.push(u8::MAX);
        key
    };
    let last = |prefix: Vec<u8>| -> Result<Option<Skill>, Error> {
        Ok(snapshot
            .scan_ordered::<SkillTable>(
                Bound::Included(&prefix),
                Bound::Excluded(&end(prefix.clone())),
                IndexOrder::Descending,
                1,
            )?
            .pop())
    };
    if let Some(bad) = last(prefix(Skill::INVALID))? {
        roster.invalid = Some((bad.holder, bad.seq));
        return Ok(Some(roster));
    }
    let mut start = prefix(Skill::ACTIVATION);
    let stop = end(start.clone());
    let mut ordered = Vec::new();
    while let Some(first) = snapshot
        .scan::<SkillTable>(Bound::Included(&start), Bound::Excluded(&stop), 1)?
        .pop()
    {
        if ordered.len() == limit {
            return Ok(None);
        }
        let id = first.skill.ok_or(INVALID)?;
        let group = |kind| {
            tuple_key(&[
                KeyPart::String(owner),
                KeyPart::I64(kind),
                KeyPart::String(&id),
            ])
        };
        let activation = group(Skill::ACTIVATION);
        start = end(activation.clone());
        let active = last(activation)?.ok_or(INVALID)?;
        let mut winner = Winner {
            order: 0,
            holder: active.holder,
            seq: active.seq,
            changed: active.seq,
            state: State::Active,
        };
        if let Some(change) = last(group(Skill::DEACTIVATION))?
            && change.seq >= active.seq
        {
            winner.changed = change.seq;
            winner.state = State::Inactive {
                inactive_reason: change.reason.ok_or(INVALID)?,
            };
        }
        ordered.push(((first.seq, first.ordinal), id, winner));
    }
    if ordered.is_empty() {
        return Ok(Some(roster));
    }
    ordered.sort_unstable_by_key(|(order, _, _)| *order);
    let mut oldest = i64::MAX;
    for (order, (_, id, mut winner)) in ordered.into_iter().enumerate() {
        winner.order = order;
        oldest = oldest.min(winner.changed);
        roster.winners.insert(id, winner);
    }
    if let Some(agent) = last(prefix(Skill::SWITCH))? {
        roster.barrier = Some((agent.seq, "agent_switched"));
    }
    let start = prefix(Skill::COMPACTION);
    let mut stop = end(start.clone());
    let mut visited = 0;
    while let Some(job) = snapshot
        .scan_ordered::<SkillTable>(
            Bound::Included(&start),
            Bound::Excluded(&stop),
            IndexOrder::Descending,
            1,
        )?
        .pop()
    {
        if job.boundary < oldest
            || roster.barrier.is_some_and(|(seq, reason)| {
                seq > job.boundary || seq == job.boundary && reason == "compacted"
            })
        {
            break;
        }
        if visited == limit {
            return Ok(None);
        }
        visited += 1;
        stop = SkillTable::primary_key(&job);
        let anchor = if let Some(revision) = job.revision {
            roster.has_lineage = true;
            compaction_anchor(snapshot, owner, job.boundary, revision, |digest| {
                roster.manifests.insert(digest);
            })?
        } else {
            job.seq
        };
        if roster.barrier.is_none_or(|(seq, _)| anchor >= seq) {
            roster.barrier = Some((anchor, "compacted"));
        }
    }
    Ok(Some(roster))
}

fn current(snapshot: &Snapshot, owner: &LosslessString) -> Result<Arc<Roster>, Error> {
    scan_session(snapshot, owner, usize::MAX)?
        .map(Arc::new)
        .ok_or(INVALID)
}

#[derive(Clone, Default)]
struct Index {
    sessions: BTreeMap<LosslessString, (u64, Arc<Roster>)>,
    tick: u64,
}

impl Index {
    fn roster_for(
        &self,
        snapshot: &Snapshot,
        owner: &LosslessString,
        observed: u64,
    ) -> Result<Arc<Roster>, Error> {
        if snapshot.projection_position_for(&[
            SkillTable::NAME,
            DiagnosticMessageTable::NAME,
            MessageTable::NAME,
            ManifestTable::NAME,
            RevisionTable::NAME,
        ]) == Some(observed)
            && let Some((_, roster)) = self.sessions.get(owner)
        {
            return Ok(roster.clone());
        }
        current(snapshot, owner)
    }

    fn refresh(
        &mut self,
        snapshot: &Snapshot,
        owner: LosslessString,
        limit: usize,
    ) -> Result<(), Error> {
        if self.sessions.get(&owner).is_some_and(|(_, roster)| {
            roster.position.is_some() && roster.position == snapshot.projection_position()
        }) {
            return Ok(());
        }
        self.sessions.remove(&owner);
        if let Some(roster) = scan_session(snapshot, &owner, limit)?
            && (!roster.winners.is_empty() || roster.invalid.is_some())
        {
            self.tick = self.tick.wrapping_add(1);
            self.sessions.insert(owner, (self.tick, Arc::new(roster)));
            if self.sessions.len() > MAX_SESSIONS
                && let Some(oldest) = self
                    .sessions
                    .iter()
                    .min_by_key(|(_, (tick, _))| *tick)
                    .map(|(id, _)| id.clone())
            {
                self.sessions.remove(&oldest);
            }
        }
        Ok(())
    }
}

impl projection::Index for Index {
    const WARM_ON_ATTACH: bool = true;
    const SOURCE: &'static str = DiagnosticMessageTable::NAME;
    const KEY: &'static str = INDEX;

    fn observes(tables: &[&str]) -> bool {
        [Self::SOURCE, RevisionTable::NAME, ManifestTable::NAME]
            .iter()
            .any(|table| tables.contains(table))
    }

    fn change_key<'a>(name: &str, bytes: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        let tag = match name {
            RevisionTable::NAME => 0,
            ManifestTable::NAME => 1,
            Self::KEY => 2,
            _ => return None,
        };
        let owner = if tag == 1 {
            bytes
        } else {
            &bytes[..bytes.len().saturating_sub(1 + size_of::<i64>())]
        };
        Some(Cow::Owned([&[tag][..], owner].concat()))
    }

    fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let mut index = Self::default();
        let mut start = Vec::new();
        for _ in 0..BOOTSTRAP_LIMIT {
            let Some(row) = snapshot
                .scan::<SkillTable>(Bound::Included(&start), Bound::Unbounded, 1)?
                .pop()
            else {
                break;
            };
            start = key(&row.owner);
            start.push(u8::MAX);
            index.refresh(snapshot, row.owner, BOOTSTRAP_LIMIT)?;
        }
        Ok(index)
    }

    fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error> {
        let (&tag, key) = key.split_first().ok_or(INVALID)?;
        let id = first_string(key).ok_or(INVALID)?;
        match tag {
            0 => {
                if self
                    .sessions
                    .get(&id)
                    .is_some_and(|(_, roster)| roster.has_lineage)
                {
                    self.refresh(snapshot, id, MAX_WINNERS)?;
                }
            }
            1 => {
                let owners = self
                    .sessions
                    .iter()
                    .filter(|(_, (_, roster))| roster.manifests.contains(&id))
                    .map(|(owner, _)| owner.clone())
                    .collect::<Vec<_>>();
                for owner in owners {
                    self.refresh(snapshot, owner, MAX_WINNERS)?;
                }
            }
            2 => self.refresh(snapshot, id, MAX_WINNERS)?,
            _ => return Err(INVALID),
        }
        Ok(())
    }
}

fn compaction_anchor(
    snapshot: &Snapshot,
    id: &LosslessString,
    boundary: i64,
    revision: i64,
    link: impl FnOnce(LosslessString),
) -> Result<i64, Error> {
    let revision_key = tuple_key(&[KeyPart::String(id), KeyPart::I64(revision)]);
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
    assert!(!index.sessions.contains_key(&owner));
}
