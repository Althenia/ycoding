use super::{index::SessionIndexSnapshot, orchestration, store::Service};
use crate::job;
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

pub fn read_from_snapshot(
    index: &SessionIndexSnapshot,
    jobs: &job::Jobs,
    active: &[session::Id],
    include_failures: bool,
) -> Outstanding {
    let status = &index.status;
    let mut owed: BTreeSet<LosslessString> = status.durable_owed.iter().cloned().collect();
    let mut running: BTreeSet<LosslessString> = status.durable_running.iter().cloned().collect();
    let waiting: BTreeSet<LosslessString> = status.durable_waiting.iter().cloned().collect();

    let shell_jobs = jobs.outstanding_sessions();
    let live_shells = jobs.shell_sessions(false);

    let mut live_owed_seeds = Vec::with_capacity(shell_jobs.len() + active.len());
    for id in &shell_jobs {
        live_owed_seeds.push(id.as_lossless().clone());
    }
    for id in active {
        live_owed_seeds.push(id.as_lossless().clone());
    }
    if !live_owed_seeds.is_empty() {
        index.extend_ancestors_into(live_owed_seeds, &mut owed);
    }

    let mut live_running_seeds = Vec::with_capacity(live_shells.len() + active.len());
    for id in &live_shells {
        live_running_seeds.push(id.as_lossless().clone());
    }
    for id in active {
        live_running_seeds.push(id.as_lossless().clone());
    }
    if !live_running_seeds.is_empty() {
        index.extend_ancestors_into(live_running_seeds, &mut running);
    }

    let failed = if include_failures {
        status.failed_roots.iter().cloned().collect()
    } else {
        BTreeSet::new()
    };
    let lost = status.lost_sessions.iter().cloned().collect();

    Outstanding {
        sessions: owed,
        running,
        waiting,
        failed,
        lost,
    }
}

pub fn read(
    sessions: &Service,
    _orchestration: &orchestration::Service,
    jobs: &job::Jobs,
    active: &[session::Id],
    include_failures: bool,
) -> Result<Outstanding, Error> {
    let index = sessions.index_snapshot()?;
    Ok(read_from_snapshot(&index, jobs, active, include_failures))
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
