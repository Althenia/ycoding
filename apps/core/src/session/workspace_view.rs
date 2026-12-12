use super::{key, store::Service};
use maitake_sync::WaitQueue;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};
use ycoding_schema::LosslessString;
use ycoding_store::{
    Error, Snapshot, TableSpec,
    analytics::facts::{BackfillTable, CursorTable},
    project::ProjectTable,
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
        Ok(self.pipeline.workspaces().await?.map(|views| {
            if sessions_only {
                views.views_sessions_only.as_ref().clone()
            } else {
                views.views_all.as_ref().clone()
            }
        }))
    }

    pub async fn workspace_when_ready_staged_async(
        &self,
        id: &LosslessString,
    ) -> Result<Result<Option<View>, Readiness>, Error> {
        Ok(self
            .pipeline
            .workspaces()
            .await?
            .map(|views| views.by_id.get(id).cloned()))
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
    ) -> usage_cells::ValidationSubscription {
        let validation_wake = wake.clone();
        self.client.observe_commits(move |tables| {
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
        });
        usage_cells::on_validated(&self.client, move || {
            if let Some(wake) = validation_wake.upgrade() {
                wake.wake();
            }
        })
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
        Ok(self
            .client
            .snapshot()?
            .get::<ProjectTable>(&key(id))?
            .is_some())
    }

    pub async fn project_recorded_staged_async(&self, id: &LosslessString) -> Result<bool, Error> {
        Ok(self
            .pipeline
            .projects()
            .await?
            .recorded_projects
            .contains(id))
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

pub(super) struct StagedViews {
    pub views_all: Arc<Vec<View>>,
    pub views_sessions_only: Arc<Vec<View>>,
    pub by_id: Arc<HashMap<LosslessString, View>>,
}

impl StagedViews {
    pub(super) fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let all = workspace_view::list(snapshot, false)?;
        let by_id = all
            .iter()
            .map(|view| (view.id.clone(), view.clone()))
            .collect();
        Ok(Self {
            views_all: Arc::new(all),
            views_sessions_only: Arc::new(workspace_view::list(snapshot, true)?),
            by_id: Arc::new(by_id),
        })
    }
}
