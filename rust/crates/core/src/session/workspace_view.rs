use super::{key, store::Service};
use ycoding_schema::LosslessString;
use ycoding_store::{
    Error,
    project::ProjectTable,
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
        let position = workspace_view::position(&self.client.snapshot()?)?;
        Ok(if position.cursor == 0 && position.high_water > 0 {
            Readiness::NotMaterialized
        } else if position.behind() > BEHIND_LIMIT {
            Readiness::Behind(position.behind())
        } else {
            Readiness::Ready
        })
    }

    pub fn views_current(&self) -> Result<bool, Error> {
        let snapshot = self.client.snapshot()?;
        Ok(workspace_view::position(&snapshot)?.behind() == 0
            && ycoding_store::usage_cells::position(&snapshot)?.behind() == 0)
    }

    pub fn workspaces(&self, sessions_only: bool) -> Result<Vec<View>, Error> {
        workspace_view::list(&self.client.snapshot()?, sessions_only)
    }

    pub fn workspace(&self, id: &LosslessString) -> Result<Option<View>, Error> {
        workspace_view::get(&self.client.snapshot()?, id)
    }

    pub fn project_recorded(&self, id: &LosslessString) -> Result<bool, Error> {
        Ok(self
            .client
            .snapshot()?
            .get::<ProjectTable>(&key(id))?
            .is_some())
    }
}
