use super::{index::SessionIndexSnapshot, store::Service};
use std::collections::BTreeSet;
use ycoding_schema::LosslessString;
use ycoding_store::Error;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outstanding {
    pub sessions: BTreeSet<LosslessString>,
    pub running: BTreeSet<LosslessString>,
    pub waiting: BTreeSet<LosslessString>,
    pub failed: BTreeSet<LosslessString>,
    pub lost: BTreeSet<LosslessString>,
}

pub struct RootStatus<'a> {
    pub running: Vec<&'a LosslessString>,
    pub attention: Vec<&'a LosslessString>,
    pub outstanding: Vec<&'a LosslessString>,
    pub failed: Vec<&'a LosslessString>,
    pub lost: Vec<&'a LosslessString>,
}

pub fn roots(index: &SessionIndexSnapshot, limit: usize) -> Option<RootStatus<'_>> {
    let activity = &index.activity;
    let running = &activity.running_roots;
    let waiting = &activity.waiting_roots;
    let lost = &activity.lost_roots;
    let failed = &index.status.failed_roots;
    if [running.len(), waiting.len(), failed.len(), lost.len()]
        .into_iter()
        .any(|count| count > limit)
    {
        return None;
    }
    let attention = waiting
        .iter()
        .chain(failed.iter())
        .chain(lost.iter())
        .collect::<BTreeSet<_>>();
    if attention.len() > limit {
        return None;
    }
    let outstanding = activity
        .owed_roots
        .iter()
        .filter(|id| !running.contains(*id))
        .take(limit.saturating_add(1))
        .collect::<Vec<_>>();
    if outstanding.len() > limit {
        return None;
    }
    Some(RootStatus {
        running: running.iter().collect(),
        attention: attention.into_iter().collect(),
        outstanding,
        failed: failed
            .iter()
            .filter(|id| !waiting.contains(*id) && !lost.contains(*id))
            .collect(),
        lost: lost.iter().filter(|id| !waiting.contains(*id)).collect(),
    })
}

/// Outstanding work from the prepared index: committed facts plus the live
/// sources folded into its activity partition.
pub fn read_from_snapshot(index: &SessionIndexSnapshot, include_failures: bool) -> Outstanding {
    Outstanding {
        sessions: index.activity.owed.iter().cloned().collect(),
        running: index.activity.running.iter().cloned().collect(),
        waiting: index.status.durable_waiting.iter().cloned().collect(),
        failed: if include_failures {
            index.status.failed_roots.iter().cloned().collect()
        } else {
            BTreeSet::new()
        },
        lost: index.status.lost_sessions.iter().cloned().collect(),
    }
}

pub fn read(sessions: &Service, include_failures: bool) -> Result<Outstanding, Error> {
    let index = sessions.index_snapshot()?;
    Ok(read_from_snapshot(&index, include_failures))
}
