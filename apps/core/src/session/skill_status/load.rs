use super::status::{finish, with_instructions};
use crate::session::index::{RECOVERY_POLL, RecoveryWait, is_recovering};
use crate::session::{
    context_manifest,
    cow_btree::CowBTreeMap,
    index::recovering,
    key,
    store::{Service, projection},
};
use std::{borrow::Cow, ops::Bound, sync::Arc};
use ycoding_schema::{
    DomainDecode, LosslessString, instruction, session, session_message,
    session_skill_status::{Conflict, Info, State},
    skill,
};
use ycoding_store::{
    Client, Error, Snapshot, TableSpec,
    session::{
        ManifestTable, MessageTable, RevisionTable,
        diagnostics::Skill,
        prepared::{Barrier, BarrierTable, WinnerTable},
    },
};

pub(in crate::session) struct Prepared {
    statuses: Vec<Info>,
    pub(in crate::session) lineage: bool,
}

static INDEXES: projection::Registry<Index> = projection::Registry::new();

pub(in crate::session) fn recover_durable_if_needed(
    client: &Client,
) -> Result<crate::session::index::Recovery, Error> {
    let Some(projection) = INDEXES.attached(client) else {
        return Ok(crate::session::index::Recovery::default());
    };
    projection.recover_durable_if_needed()
}

impl Service {
    pub async fn skills_async(
        &self,
        id: &session::Id,
        instruction_keys: &[instruction::Key],
    ) -> Result<Vec<Info>, Error> {
        let mut wait = RecoveryWait::new();
        loop {
            let service = self.clone();
            let id = id.clone();
            let keys = instruction_keys.to_vec();
            let read = match INDEXES.attach(&self.client).ready().await {
                Ok(_) => {
                    crate::session::read_pipeline::read_rows(move || service.skills(&id, &keys))
                        .await
                }
                Err(error) => Err(error),
            };
            match read {
                Err(error) if is_recovering(&error) && wait.progressing() => {
                    crate::exec::sleep(RECOVERY_POLL).await;
                }
                result => return result,
            }
        }
    }

    pub(in crate::session) fn skills_once_recovered(
        &self,
        id: &session::Id,
        instruction_keys: &[instruction::Key],
    ) -> Result<Vec<Info>, Error> {
        let mut wait = RecoveryWait::new();
        loop {
            match self.skills(id, instruction_keys) {
                Err(error) if is_recovering(&error) && wait.progressing() => {
                    std::thread::sleep(RECOVERY_POLL);
                }
                result => return result,
            }
        }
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
    }

    pub(in crate::session) fn loader(
        client: &Client,
    ) -> impl Fn(&Snapshot, &session::Id) -> Result<Self, Error> + Send + Sync + 'static {
        let projection = INDEXES.attach(client);
        move |snapshot, id| {
            let owner = id.as_lossless();
            let bounds = match projection.read(|index| {
                if index.versions != versions(snapshot) {
                    return Err(recovering());
                }
                Ok(index.bounds(owner))
            }) {
                Err(error) if crate::session::index::is_recovering(&error) => {
                    match projection.recent(snapshot)? {
                        Some(index) if index.versions == versions(snapshot) => index.bounds(owner),
                        _ => Index::small(snapshot, owner)?,
                    }
                }
                result => result?,
            };
            if let Some(holder) = bounds.invalid {
                snapshot
                    .get::<MessageTable>(&key(&holder))?
                    .ok_or(INVALID)?
                    .info()?;
                return Err(INVALID);
            }
            let mut start = key(owner);
            let mut end = start.clone();
            end.push(u8::MAX);
            let mut ordered = Vec::new();
            loop {
                let rows = snapshot.scan::<WinnerTable>(
                    Bound::Included(&start),
                    Bound::Excluded(&end),
                    128,
                )?;
                let done = rows.len() < 128;
                if !done {
                    start = WinnerTable::primary_key(rows.last().expect("full winner page"));
                    start.push(0);
                }
                for row in rows {
                    let inactive = match bounds.latest {
                        Some((seq, reason)) if seq >= row.changed => Some(reason.into()),
                        _ => row.inactive,
                    };
                    let state = inactive.map_or(State::Active, |inactive_reason| State::Inactive {
                        inactive_reason,
                    });
                    let declarations = match row.declarations {
                        None => skill::Conflicts {
                            skills: Vec::new(),
                            instructions: Vec::new(),
                        },
                        Some(value) => skill::Conflicts::decode(&value).map_err(|_| INVALID)?,
                    };
                    ordered.push((
                        (row.first, row.ordinal),
                        Info {
                            id: row.skill,
                            name: row.name,
                            content: row.content,
                            activated_by: row.source,
                            activation_message_id: session_message::Id::new(row.holder)
                                .map_err(|_| INVALID)?,
                            declarations,
                            state,
                            conflicts: Vec::new(),
                        },
                    ));
                }
                if done {
                    break;
                }
            }
            ordered.sort_unstable_by_key(|(order, _)| *order);
            Ok(Self {
                statuses: finish(ordered.into_iter().map(|(_, s)| s).collect(), &[]),
                lineage: bounds.lineage,
            })
        }
    }
}

const INVALID: Error = Error::Incompatible("inconsistent skill status projection");
type Rank = (i64, i64, i64);
type Links = CowBTreeMap<Arc<[u8]>, ()>;

#[derive(Default)]
struct Bounds {
    latest: Option<(i64, &'static str)>,
    invalid: Option<LosslessString>,
    lineage: bool,
}

#[derive(Clone, Default)]
struct Controls {
    ordered: CowBTreeMap<Rank, ()>,
    invalid: CowBTreeMap<i64, LosslessString>,
    linked: usize,
}

#[derive(Clone)]
struct Link {
    row: Barrier,
    rank: Rank,
    revision: Option<Arc<[u8]>>,
    digest: Option<Arc<[u8]>>,
}

#[derive(Clone, Default)]
struct Index {
    owners: CowBTreeMap<LosslessString, Controls>,
    links: CowBTreeMap<Arc<[u8]>, Arc<Link>>,
    revisions: CowBTreeMap<Arc<[u8]>, Links>,
    manifests: CowBTreeMap<Arc<[u8]>, (Option<i64>, Links)>,
    versions: [Option<u64>; 3],
}

fn versions(snapshot: &Snapshot) -> [Option<u64>; 3] {
    [
        snapshot.table_version::<BarrierTable>(),
        snapshot.table_version::<RevisionTable>(),
        snapshot.table_version::<ManifestTable>(),
    ]
}

impl Index {
    fn bounds(&self, owner: &LosslessString) -> Bounds {
        let Some(c) = self.owners.get(owner) else {
            return Bounds::default();
        };
        Bounds {
            latest: c.ordered.last_key_value().map(|(&(seq, kind, _), _)| {
                (
                    seq,
                    if kind == Skill::SWITCH {
                        "agent_switched"
                    } else {
                        "compacted"
                    },
                )
            }),
            invalid: c.invalid.last_key_value().map(|(_, id)| id.clone()),
            lineage: c.linked > 0,
        }
    }

    fn remove(&mut self, primary: &[u8]) {
        let Some(link) = self.links.remove(primary) else {
            return;
        };
        if let Some(digest) = &link.digest {
            let (_, links) = self.manifests.get_mut(digest).expect("manifest links");
            links.remove(primary);
            if links.is_empty() {
                self.manifests.remove(digest);
            }
        }
        if let Some(revision) = &link.revision {
            let links = self.revisions.get_mut(revision).expect("revision links");
            links.remove(primary);
            if links.is_empty() {
                self.revisions.remove(revision);
            }
        }
        let c = self.owners.get_mut(&link.row.owner).expect("barrier owner");
        c.linked -= usize::from(link.revision.is_some());
        c.invalid.remove(&link.row.seq);
        c.ordered.remove(&link.rank);
        if c.invalid.is_empty() && c.ordered.is_empty() {
            self.owners.remove(&link.row.owner);
        }
    }

    fn insert(&mut self, snapshot: &Snapshot, row: Barrier) -> Result<(), Error> {
        let primary: Arc<[u8]> = BarrierTable::primary_key(&row).into();
        let mut anchor = row.boundary;
        let mut revision = None;
        let mut digest = None;
        if let Some(number) = row.revision {
            let raw: Arc<[u8]> = ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&row.owner),
                ycoding_store::KeyPart::I64(number),
            ])
            .into();
            if !self.revisions.contains_key(&raw) {
                self.revisions.insert(raw.clone(), Links::new());
            }
            self.revisions
                .get_mut(&raw)
                .expect("revision links")
                .insert(primary.clone(), ());
            if let Some(id) = snapshot
                .get::<RevisionTable>(&raw)?
                .and_then(|r| r.manifest_digest)
            {
                let raw: Arc<[u8]> = key(&id).into();
                if !self.manifests.contains_key(&raw) {
                    let covered = coverage(snapshot, &raw)?;
                    self.manifests.insert(raw.clone(), (covered, Links::new()));
                }
                let (covered, links) = self.manifests.get_mut(&raw).expect("manifest links");
                links.insert(primary.clone(), ());
                anchor = anchor.min(covered.unwrap_or(anchor));
                digest = Some(raw);
            }
            revision = Some(raw);
        }
        if !self.owners.contains_key(&row.owner) {
            self.owners.insert(row.owner.clone(), Controls::default());
        }
        let c = self.owners.get_mut(&row.owner).expect("barrier owner");
        let rank = (anchor, row.kind, row.seq);
        if row.kind == Skill::INVALID {
            c.invalid.insert(row.seq, row.holder.clone());
        } else {
            c.ordered.insert(rank, ());
        }
        c.linked += usize::from(revision.is_some());
        self.links.insert(
            primary,
            Arc::new(Link {
                row,
                rank,
                revision,
                digest,
            }),
        );
        Ok(())
    }

    fn small(snapshot: &Snapshot, owner: &LosslessString) -> Result<Bounds, Error> {
        let start = key(owner);
        let mut end = start.clone();
        end.push(u8::MAX);
        let rows =
            snapshot.scan::<BarrierTable>(Bound::Included(&start), Bound::Excluded(&end), 9)?;
        if rows.len() > 8 {
            return Err(recovering());
        }
        let mut index = Self::default();
        for row in rows {
            index.insert(snapshot, row)?;
        }
        Ok(index.bounds(owner))
    }
}

fn coverage(snapshot: &Snapshot, raw: &[u8]) -> Result<Option<i64>, Error> {
    Ok(snapshot
        .get::<ManifestTable>(raw)?
        .filter(|blob| crate::session::model_history::authentic(blob, &blob.digest))
        .and_then(|blob| context_manifest::parse_manifest(blob.content.value()).ok())
        .and_then(|m| m.summary)
        .map(|s| s.covered_through.seq.get()))
}

impl projection::Index for Index {
    const SOURCE: &'static str = BarrierTable::NAME;
    const KEY: &'static str = BarrierTable::NAME;
    fn observes(tables: &[&str]) -> bool {
        [Self::SOURCE, RevisionTable::NAME, ManifestTable::NAME]
            .iter()
            .any(|name| tables.contains(name))
    }
    fn reload_without_keys() -> bool {
        true
    }
    fn change_key<'a>(name: &str, bytes: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        let tag = match name {
            Self::KEY => 0,
            RevisionTable::NAME => 1,
            ManifestTable::NAME => 2,
            _ => return None,
        };
        Some(Cow::Owned([&[tag][..], bytes].concat()))
    }
    fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let mut index = Self {
            versions: versions(snapshot),
            ..Self::default()
        };
        let mut after: Option<Vec<u8>> = None;
        loop {
            let page = match snapshot.scan::<BarrierTable>(
                after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
                128,
            ) {
                Err(Error::UnregisteredTable(_)) => return Ok(index),
                rows => rows?,
            };
            let done = page.len() < 128;
            after = page.last().map(BarrierTable::primary_key);
            for row in page {
                index.insert(snapshot, row)?;
            }
            if done {
                return Ok(index);
            }
        }
    }
    fn update(&mut self, snapshot: &Snapshot, raw: &[u8]) -> Result<(), Error> {
        self.versions = versions(snapshot);
        let (&tag, raw) = raw.split_first().ok_or(INVALID)?;
        match tag {
            0 => {
                self.remove(raw);
                if let Some(row) = snapshot.get::<BarrierTable>(raw)? {
                    self.insert(snapshot, row)?;
                }
            }
            1 => {
                if let Some(links) = self.revisions.get(raw).cloned() {
                    for primary in links.keys() {
                        let row = self.links.get(primary).ok_or(INVALID)?.row.clone();
                        self.remove(primary);
                        self.insert(snapshot, row)?;
                    }
                }
            }
            2 => {
                if let Some((old, links)) = self.manifests.get_mut(raw) {
                    let next = coverage(snapshot, raw)?;
                    if *old != next {
                        *old = next;
                        for primary in links.keys() {
                            let link = Arc::make_mut(self.links.get_mut(primary).ok_or(INVALID)?);
                            let c = self.owners.get_mut(&link.row.owner).ok_or(INVALID)?;
                            c.ordered.remove(&link.rank);
                            link.rank.0 = link.row.boundary.min(next.unwrap_or(i64::MAX));
                            c.ordered.insert(link.rank, ());
                        }
                    }
                }
            }
            _ => return Err(INVALID),
        }
        Ok(())
    }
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
    let owner = "ses_cold".into();
    store
        .submit(|tx| {
            BarrierTable::insert(
                tx,
                &Barrier {
                    owner: "ses_cold".into(),
                    kind: Skill::SWITCH,
                    seq: 5,
                    boundary: 5,
                    revision: None,
                    holder: "msg_late".into(),
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let index = <Index as projection::Index>::load(&store.snapshot().unwrap()).unwrap();
    assert_ne!(index.versions, versions(&old));
    assert!(Index::small(&old, &owner).unwrap().latest.is_none());
    assert_eq!(index.bounds(&owner).latest, Some((5, "agent_switched")));
}
