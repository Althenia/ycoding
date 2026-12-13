use super::{cow_btree::CowBTreeMap, key, store::Service};
use maitake_sync::WaitQueue;
use std::sync::{Arc, Weak};
use ycoding_schema::LosslessString;
use ycoding_store::{
    Error, Snapshot, TableSpec,
    analytics::facts::{BackfillTable, CursorTable},
    usage_cells,
    workspace_view::{self, View},
};

pub const BEHIND_LIMIT: i64 = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Readiness {
    Ready,
    Behind(i64),
    NotMaterialized,
}

impl Readiness {
    pub fn reason(&self) -> Option<String> {
        match self {
            Self::Ready => None,
            Self::Behind(count) => Some(format!(
                "Workspace view is catching up, {count} source changes behind the change log"
            )),
            Self::NotMaterialized => {
                Some("Workspace view is not materialized yet; the consumer has not applied the change log".into())
            }
        }
    }
}

impl Service {
    pub fn workspace_readiness(&self) -> Result<Readiness, Error> {
        readiness_in(&self.client.snapshot()?)
    }

    pub async fn workspaces_when_ready_staged_async(
        &self,
        sessions_only: bool,
    ) -> Result<Result<Vec<View>, Readiness>, Error> {
        if let Some(views) = self.pipeline.workspaces()? {
            return Ok(views.map(|views| views.list(sessions_only)));
        }
        let service = self.clone();
        super::read_pipeline::read_rows(move || service.workspaces_when_ready(sessions_only)).await
    }

    pub async fn workspace_when_ready_staged_async(
        &self,
        id: &LosslessString,
    ) -> Result<Result<Option<View>, Readiness>, Error> {
        if let Some(views) = self.pipeline.workspaces()? {
            return Ok(views.map(|views| views.by_id.get(id).map(|view| view.as_ref().clone())));
        }
        let service = self.clone();
        let id = id.clone();
        super::read_pipeline::read_rows(move || service.workspace_when_ready(&id)).await
    }

    pub fn views_current(&self) -> Result<bool, Error> {
        let snapshot = self.client.snapshot()?;
        Ok(!workspace_view::rebuilding(&snapshot)?
            && workspace_view::position(&snapshot)?.behind() == 0
            && usage_cells::position(&snapshot)?.behind() == 0
            && usage_cells::ready(&snapshot)?)
    }

    pub fn wake_on_view_progress(
        &self,
        wake: Weak<WaitQueue>,
    ) -> Result<
        (
            usage_cells::ValidationSubscription,
            ycoding_store::Observation,
        ),
        Error,
    > {
        let validation_wake = wake.clone();
        let observation = self.client.observe_commit_batches(move |tables| {
            let Some(wake) = wake.upgrade() else {
                return false;
            };
            if tables.contains(&CursorTable::NAME)
                || tables.contains(&BackfillTable::NAME)
                || tables.contains(&usage_cells::BackfillTable::NAME)
                || tables.contains(&ycoding_store::resources::SequenceTable::NAME)
            {
                wake.wake();
            }
            true
        })?;
        let validation = usage_cells::on_validated(&self.client, move || {
            if let Some(wake) = validation_wake.upgrade() {
                wake.wake();
            }
        });
        Ok((validation, observation))
    }

    fn workspace_snapshot(&self) -> Result<ycoding_store::Snapshot, Error> {
        let snapshot = self.client.snapshot()?;
        if workspace_view::rebuilding(&snapshot)? {
            return Err(Error::Rejected("workspace view is being rebuilt"));
        }
        Ok(snapshot)
    }

    pub fn workspaces(&self, sessions_only: bool) -> Result<Vec<View>, Error> {
        workspace_view::list(&self.workspace_snapshot()?, sessions_only)
    }

    pub fn workspace(&self, id: &LosslessString) -> Result<Option<View>, Error> {
        workspace_view::get(&self.workspace_snapshot()?, id)
    }

    pub fn project_recorded(&self, id: &LosslessString) -> Result<bool, Error> {
        Ok(self.index_snapshot()?.projects.recorded(id))
    }

    pub async fn project_recorded_staged_async(&self, id: &LosslessString) -> Result<bool, Error> {
        self.project_recorded(id)
    }
}

pub(super) fn readiness_in(snapshot: &Snapshot) -> Result<Readiness, Error> {
    let position = workspace_view::position(snapshot)?;
    Ok(
        if workspace_view::rebuilding(snapshot)?
            || (position.cursor == 0 && position.high_water > 0)
        {
            Readiness::NotMaterialized
        } else if position.behind() > BEHIND_LIMIT {
            Readiness::Behind(position.behind())
        } else {
            Readiness::Ready
        },
    )
}

type Order = (
    LosslessString,
    LosslessString,
    Option<LosslessString>,
    LosslessString,
);

#[derive(Clone, Default)]
pub(super) struct StagedViews {
    by_id: CowBTreeMap<LosslessString, Arc<View>>,
    with_sessions: CowBTreeMap<Order, Arc<View>>,
}

fn order(view: &View) -> Order {
    (
        view.project_id.clone(),
        view.directory.clone(),
        view.workspace_id.clone(),
        view.id.clone(),
    )
}

impl StagedViews {
    fn list(&self, sessions_only: bool) -> Vec<View> {
        if sessions_only {
            return self
                .with_sessions
                .values()
                .map(|row| row.as_ref().clone())
                .collect();
        }
        self.by_id
            .values()
            .map(|row| row.as_ref().clone())
            .collect()
    }

    fn insert(&mut self, view: View) {
        let view = Arc::new(view);
        if view.sessions > 0 {
            self.with_sessions.insert(order(&view), view.clone());
        }
        self.by_id.insert(view.id.clone(), view);
    }

    pub(super) fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let mut result = Self::default();
        let mut after = None;
        loop {
            let lower = after
                .as_deref()
                .map_or(std::ops::Bound::Unbounded, std::ops::Bound::Excluded);
            let page = snapshot.scan::<workspace_view::ViewTable>(
                lower,
                std::ops::Bound::Unbounded,
                256,
            )?;
            let Some(last) = page.last() else {
                return Ok(result);
            };
            after = Some(key(&last.id));
            let done = page.len() < 256;
            for view in page {
                result.insert(view);
            }
            if done {
                return Ok(result);
            }
        }
    }

    pub(super) fn update(
        &self,
        snapshot: &Snapshot,
        keys: &std::collections::HashSet<Vec<u8>>,
    ) -> Result<Self, Error> {
        let mut next = self.clone();
        for primary in keys {
            let id = super::index::decode_string_key(primary)
                .ok_or(Error::Rejected("invalid workspace key"))?;
            if let Some(old) = next.by_id.remove(&id)
                && old.sessions > 0
            {
                next.with_sessions.remove(&order(&old));
            }
            if let Some(row) = snapshot.get::<workspace_view::ViewTable>(primary)? {
                next.insert(row);
            }
        }
        Ok(next)
    }
}
