use super::{orchestration, store::Service};
use crate::{job, platform::shell::ledger::Ledger};
use std::collections::{BTreeMap, BTreeSet};
use ycoding_schema::{LosslessString, session};
use ycoding_store::{
    Error, KeyPart, Snapshot,
    session::{SessionTable, TaskTable},
    tuple_key,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outstanding {
    pub sessions: BTreeSet<LosslessString>,
    pub running: BTreeSet<LosslessString>,
    pub waiting: BTreeSet<LosslessString>,
    pub failed: BTreeSet<LosslessString>,
    pub lost: BTreeSet<LosslessString>,
}

pub fn read(
    sessions: &Service,
    orchestration: &orchestration::Service,
    jobs: &job::Jobs,
    active: &[session::Id],
    include_failures: bool,
) -> Result<Outstanding, Error> {
    let index = sessions.index_snapshot()?;
    let shell_jobs = jobs.outstanding_sessions();
    let durable = index.outstanding_durable(include_failures);
    let mut owed = durable.owed;
    let mut running = durable.running;
    let waiting = durable.waiting;
    owed.extend(shell_jobs.iter().map(|id| id.as_lossless().clone()));
    owed.extend(active.iter().map(|id| id.as_lossless().clone()));
    running.extend(active.iter().map(|id| id.as_lossless().clone()));
    running.extend(
        jobs.shell_sessions(false)
            .into_iter()
            .map(|id| id.as_lossless().clone()),
    );
    let owed = index.ancestors_of(owed);
    let running = index.ancestors_of(running);
    let waiting = index.ancestors_of(waiting);

    let mut lost = Ledger::new(sessions.client.clone())
        .lost_sessions()?
        .into_iter()
        .collect::<BTreeSet<_>>();
    lost.extend(orchestration.lost_sessions()?);

    Ok(Outstanding {
        sessions: owed,
        running,
        waiting,
        failed: durable.failed,
        lost,
    })
}

fn running_task(state: &LosslessString) -> bool {
    matches!(state.as_str(), Some("starting" | "running" | "cancelling"))
}

pub(crate) fn running_in<'a>(
    snapshot: &Snapshot,
    roots: impl Iterator<Item = &'a session::Id>,
    jobs: &job::Jobs,
    active: Vec<session::Id>,
) -> Result<BTreeSet<LosslessString>, Error> {
    let live = jobs
        .shell_sessions(false)
        .into_iter()
        .chain(active)
        .map(|id| id.as_lossless().clone())
        .collect::<BTreeSet<_>>();
    let mut running = BTreeSet::new();
    let mut reader = super::family::Reader::Snapshot(snapshot);
    for root in roots {
        for id in super::family::members(&mut reader, root.as_lossless())? {
            if live.contains(&id)
                || snapshot
                    .get::<TaskTable>(&super::key(&id))?
                    .is_some_and(|task| running_task(&task.state))
            {
                running.insert(id);
            }
        }
    }
    ancestors(snapshot, &mut BTreeMap::new(), running)
}

#[derive(Clone)]
enum Parent {
    Missing,
    Root,
    Session(LosslessString),
}

fn parent(
    snapshot: &Snapshot,
    parents: &mut BTreeMap<LosslessString, Parent>,
    id: &LosslessString,
) -> Result<Parent, Error> {
    if let Some(parent) = parents.get(id) {
        return Ok(parent.clone());
    }
    let parent = match snapshot.get::<SessionTable>(&tuple_key(&[KeyPart::String(id)]))? {
        None => Parent::Missing,
        Some(row) => row.parent_id.map_or(Parent::Root, Parent::Session),
    };
    parents.insert(id.clone(), parent.clone());
    Ok(parent)
}

fn ancestors(
    snapshot: &Snapshot,
    parents: &mut BTreeMap<LosslessString, Parent>,
    ids: BTreeSet<LosslessString>,
) -> Result<BTreeSet<LosslessString>, Error> {
    let mut family = BTreeSet::new();
    for id in ids {
        let mut current = id;
        while family.insert(current.clone()) {
            match parent(snapshot, parents, &current)? {
                Parent::Session(next) => current = next,
                Parent::Root | Parent::Missing => break,
            }
        }
    }
    Ok(family)
}
