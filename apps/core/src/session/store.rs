use super::{
    index::{SessionEntry, SessionIndex, SessionIndexSnapshot},
    key,
    read_pipeline::ReadPipeline,
    workspace_view::{Readiness, readiness_in},
};
use std::sync::Arc;
use ycoding_schema::{LosslessString, ObjectEncoder, session, session_message};
use ycoding_store::{
    Client, Error, TableSpec,
    analytics::facts,
    resources::{ExternalInvocation, ExternalInvocationTable},
    session::{Event, EventTable, Message, MessageTable, NewEvent, SessionTable},
    workspace_view::{self, View},
};

pub(crate) mod projection;

pub use super::index::FactHold;

const FACT_PAGE: usize = 256;

pub struct FactEvents {
    pub events: Vec<Event>,
    pub through: i64,
    pub retired: bool,
}

#[derive(Clone)]
pub struct Service {
    pub(crate) client: Client,
    pub(super) index: Arc<SessionIndex>,
    pub(super) pipeline: Arc<ReadPipeline>,
}

impl Service {
    pub fn for_refinement(client: Client) -> Self {
        Self {
            index: SessionIndex::for_client(&client),
            pipeline: ReadPipeline::for_refinement(&client),
            client,
        }
    }

    pub fn new(client: Client) -> Self {
        let index = SessionIndex::for_client(&client);
        let pipeline = ReadPipeline::for_client(&client);
        Self {
            client,
            index,
            pipeline,
        }
    }

    /// A live source that folds a producer's Session set into the prepared
    /// activity of this store's index.
    pub fn live_source(&self, kind: super::index::Live) -> super::activity::Source {
        super::activity::Source::new(Arc::clone(&self.index), kind)
    }

    pub fn hold_facts(&self) -> FactHold {
        self.index.hold_facts()
    }

    pub fn fact_high_water(&self) -> Result<i64, Error> {
        Ok(facts::position(&self.client.snapshot()?, "")?.high_water)
    }

    pub fn events_after(&self, after: i64) -> Result<FactEvents, Error> {
        let snapshot = self.client.snapshot()?;
        let floor = facts::retained_floor(&snapshot)?;
        let mut through = after.max(floor);
        let mut events = Vec::new();
        for fact in facts::page(&snapshot, through, FACT_PAGE)? {
            through = fact.sequence;
            if fact.change == facts::Change::Put
                && fact.kind.as_str() == Some(EventTable::NAME)
                && let Some(event) = snapshot.get::<EventTable>(&fact.identity)?
            {
                events.push(event);
            }
        }
        Ok(FactEvents {
            events,
            through,
            retired: floor > after,
        })
    }

    pub fn index_snapshot(&self) -> Result<Arc<SessionIndexSnapshot>, Error> {
        self.index.snapshot()
    }

    pub fn recover_index_if_needed(&self) -> Result<bool, Error> {
        self.index
            .recover_if_needed(&self.client)
            .map(|recovery| recovery.recovered)
    }

    pub fn index_is_degraded(&self) -> bool {
        self.index.is_degraded()
    }

    pub fn get_cached(&self, id: &session::Id) -> Result<Option<Arc<SessionEntry>>, Error> {
        self.index.get_cached(id)
    }

    pub fn root_id_of(&self, id: &LosslessString) -> Result<Option<LosslessString>, Error> {
        self.index.root_id_of(id)
    }

    pub fn children_of(&self, parent_id: &LosslessString) -> Result<Vec<Arc<SessionEntry>>, Error> {
        self.index.children_of(parent_id)
    }

    pub fn workspaces_when_ready(
        &self,
        sessions_only: bool,
    ) -> Result<Result<Vec<View>, Readiness>, Error> {
        let snapshot = self.client.snapshot()?;
        let readiness = readiness_in(&snapshot)?;
        if readiness != Readiness::Ready {
            return Ok(Err(readiness));
        }
        Ok(Ok(workspace_view::list(&snapshot, sessions_only)?))
    }

    pub fn workspace_when_ready(
        &self,
        id: &LosslessString,
    ) -> Result<Result<Option<View>, Readiness>, Error> {
        let snapshot = self.client.snapshot()?;
        let readiness = readiness_in(&snapshot)?;
        if readiness != Readiness::Ready {
            return Ok(Err(readiness));
        }
        Ok(Ok(workspace_view::get(&snapshot, id)?))
    }

    pub fn external_invocation(
        &self,
        id: &LosslessString,
    ) -> Result<Option<ExternalInvocation>, Error> {
        self.client
            .snapshot()?
            .get::<ExternalInvocationTable>(&key(id))
    }

    pub async fn admit_external_invocation(
        &self,
        row: ExternalInvocation,
    ) -> Result<ExternalInvocation, Error> {
        self.client
            .submit(move |tx| {
                if let Some(existing) = tx.get::<ExternalInvocationTable>(&key(&row.id))? {
                    if existing.source != row.source
                        || existing.target_session_id != row.target_session_id
                        || existing.name != row.name
                        || existing.request_digest != row.request_digest
                    {
                        return Err(
                            tx.reject(Error::Rejected("conflicting external invocation retry"))
                        );
                    }
                    return Ok(existing);
                }
                if let Some(target) = &row.target_session_id
                    && ycoding_store::session::deleted(tx, target)?
                {
                    return Err(tx.reject(Error::Domain {
                        kind: "aggregate_deleted",
                        message: "The target Session was deleted",
                    }));
                }
                ExternalInvocationTable::insert(tx, &row)?;
                Ok(row)
            })?
            .await
    }

    pub async fn settle_external_invocation(
        &self,
        id: LosslessString,
        state: LosslessString,
        outcome: Option<ycoding_store::session::Document<ycoding_schema::domain::Json>>,
        time_updated: i64,
    ) -> Result<ExternalInvocation, Error> {
        self.client
            .submit(move |tx| {
                let mut row = tx
                    .get::<ExternalInvocationTable>(&key(&id))?
                    .ok_or_else(|| tx.reject(Error::Rejected("external invocation not found")))?;
                if matches!(
                    row.state.as_str(),
                    Some("completed" | "failed" | "cancelled" | "outcome_unknown")
                ) {
                    return Ok(row);
                }
                row.state = state;
                row.outcome = outcome;
                row.time_updated = time_updated;
                ExternalInvocationTable::put(tx, &row)?;
                Ok(row)
            })?
            .await
    }

    pub async fn dispatch_external_invocation(
        &self,
        id: LosslessString,
        time_updated: i64,
    ) -> Result<bool, Error> {
        self.client
            .submit(move |tx| {
                let mut row = tx
                    .get::<ExternalInvocationTable>(&key(&id))?
                    .ok_or_else(|| tx.reject(Error::Rejected("external invocation not found")))?;
                if row.state.as_str() != Some("admitted") {
                    return Ok(false);
                }
                row.state = "dispatched".into();
                row.time_updated = time_updated;
                ExternalInvocationTable::put(tx, &row)?;
                Ok(true)
            })?
            .await
    }

    pub async fn cancel_external_invocation(
        &self,
        id: LosslessString,
        time_updated: i64,
    ) -> Result<ExternalInvocation, Error> {
        self.client
            .submit(move |tx| {
                let mut row = tx
                    .get::<ExternalInvocationTable>(&key(&id))?
                    .ok_or_else(|| tx.reject(Error::Rejected("external invocation not found")))?;
                if !matches!(
                    row.state.as_str(),
                    Some("completed" | "failed" | "cancelled" | "outcome_unknown")
                ) {
                    row.cancel_requested = 1;
                    row.time_updated = time_updated;
                    ExternalInvocationTable::put(tx, &row)?;
                }
                Ok(row)
            })?
            .await
    }

    pub async fn mark_cue(
        &self,
        session: LosslessString,
        event: &'static str,
        identity: LosslessString,
        now: i64,
    ) -> Result<(), Error> {
        self.client
            .submit(move |tx| super::skill::mark_cue(tx, &session, event, &identity, now))?
            .await
    }

    pub fn get(&self, id: &session::Id) -> Result<Option<session::Info>, Error> {
        Ok(self.get_cached(id)?.map(|entry| entry.info.clone()))
    }

    pub async fn get_async(&self, id: &session::Id) -> Result<Option<session::Info>, Error> {
        Ok(self
            .get_cached_async(id)
            .await?
            .map(|entry| entry.info.clone()))
    }

    pub async fn get_cached_async(
        &self,
        id: &session::Id,
    ) -> Result<Option<Arc<SessionEntry>>, Error> {
        match self.index.snapshot() {
            Ok(snapshot) => Ok(snapshot.get(id.as_lossless()).cloned()),
            Err(error) if super::index::is_recovering(&error) => {
                let index = self.index.clone();
                let id = id.clone();
                crate::exec::spawn_read_blocking(move || index.get_cached(&id))
                    .await
                    .map_err(|error| {
                        if error.is_overloaded() {
                            Error::QueueFull
                        } else {
                            Error::Closed
                        }
                    })?
            }
            Err(error) => Err(error),
        }
    }

    pub fn message(
        &self,
        id: &session_message::Id,
    ) -> Result<Option<(session::Id, session_message::Info)>, Error> {
        self.client
            .snapshot()?
            .get::<MessageTable>(&key(id.as_lossless()))?
            .map(|row| {
                let message = row.info()?;
                Ok((
                    session::Id::new(row.session_id)
                        .map_err(|error| Error::Record(Box::new(error)))?,
                    message,
                ))
            })
            .transpose()
    }

    /// Reads one stored message of a Session with the revision it was stored at. The rows of a deleted
    /// Session stay stored until they are purged, so the Session has to exist in the same snapshot.
    /// Messages of any size pass here, so only one of them is held in memory at a time.
    pub fn read_message<T>(
        &self,
        owner: &session::Id,
        id: &session_message::Id,
        read: impl FnOnce(Message, String) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        let _turn = super::transcript::decoding_turn(i64::MAX);
        let snapshot = self.client.snapshot()?;
        if snapshot
            .get::<SessionTable>(&key(owner.as_lossless()))?
            .is_none()
        {
            return Err(Error::Domain {
                kind: "not_found",
                message: "Session not found",
            });
        }
        let Some(row) = snapshot
            .get::<MessageTable>(&key(id.as_lossless()))?
            .filter(|row| row.session_id == *owner.as_lossless())
        else {
            return Ok(None);
        };
        let revision = super::transcript::row_revision(&snapshot, owner.as_lossless(), &row)?;
        drop(snapshot);
        read(row, revision).map(Some)
    }

    pub async fn delete_message(
        &self,
        id: &session::Id,
        message_id: &session_message::Id,
        now: i64,
    ) -> Result<(), Error> {
        let id = id.clone();
        let message_id = message_id.clone();
        self.client
            .submit(move |tx| {
                if tx.get::<SessionTable>(&key(id.as_lossless()))?.is_none() {
                    return Err(Error::Domain {
                        kind: "not_found",
                        message: "Session not found",
                    });
                }
                let row = tx
                    .get::<MessageTable>(&key(message_id.as_lossless()))?
                    .filter(|row| row.session_id == *id.as_lossless())
                    .ok_or(Error::Domain {
                        kind: "message_not_found",
                        message: "This message is no longer available.",
                    })?;
                let not_owned = Error::Domain {
                    kind: "message_not_owned",
                    message: "You can only delete your own messages.",
                };
                let session_message::Info::User(user) = row.info()? else {
                    return Err(not_owned);
                };
                if super::pending::input_origin(user.metadata.as_ref()) != Some("direct") {
                    return Err(not_owned);
                }
                if user.time.consumed.is_some() {
                    return Err(Error::Domain {
                        kind: "message_read",
                        message: "YCoding has already read this message.",
                    });
                }
                super::projector::append(
                    tx,
                    &NewEvent {
                        id: super::projector::random_event_id()?.as_lossless().clone(),
                        aggregate_id: id.as_lossless().clone(),
                        created: now,
                        type_: "session.input.deleted.1".into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", &id)
                            .field("inputID", &message_id)
                            .finish(),
                    },
                )?;
                Ok(())
            })?
            .await
    }

    pub fn profile_binding(
        &self,
        id: &session::Id,
    ) -> Result<Option<ycoding_schema::session_event::ProfileBinding>, Error> {
        self.client
            .snapshot()?
            .get::<SessionTable>(&key(id.as_lossless()))?
            .and_then(|row| row.profile_binding)
            .map(|binding| binding.domain())
            .transpose()
    }

    pub async fn consume_suspended(&self, id: &session::Id) -> Result<bool, Error> {
        let id = id.as_lossless().clone();
        self.client
            .submit(move |tx| {
                let Some(mut row) = tx.get::<SessionTable>(&key(&id))? else {
                    return Ok(false);
                };
                if row.time_suspended.take().is_none() {
                    return Ok(false);
                }
                SessionTable::put(tx, &row)?;
                Ok(true)
            })?
            .await
    }

    pub async fn suspend(&self, ids: &[session::Id], now: i64) -> Result<(), Error> {
        let snapshot = self.client.snapshot()?;
        let mut readable = Vec::with_capacity(ids.len());
        for id in ids {
            match snapshot.get::<SessionTable>(&key(id.as_lossless())) {
                Ok(_) => readable.push(id.clone()),
                Err(error) if error.stops_start() => return Err(error),
                Err(_) => {
                    let id = id.as_lossless().to_utf8().unwrap_or_default();
                    crate::skip::report("Session suspension", &id, crate::skip::UNREADABLE);
                }
            }
        }
        drop(snapshot);
        self.client
            .submit_closing(move |tx| {
                for id in readable {
                    if let Some(mut row) = tx.get::<SessionTable>(&key(id.as_lossless()))?
                        && row.time_suspended.is_none()
                    {
                        row.time_suspended = Some(now);
                        SessionTable::put(tx, &row)?;
                    }
                }
                Ok(())
            })?
            .await
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use futures_util::FutureExt as _;

    pub(crate) async fn refinement_session() -> (ycoding_store::Store, Service, session::Info) {
        use crate::platform::{git, project_identity};
        use ycoding_store::{Metadata, Options, Store, native, project::Project};
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new(crate::platform::random().unwrap(), 1),
        )
        .unwrap();
        let trial = Service::for_refinement(store.client());
        let id = session::Id::new(crate::platform::identifier("ses_").unwrap()).unwrap();
        let repository = crate::exec::spawn_blocking(|| {
            project_identity::resolve(
                &git::Service::new(1024 * 1024),
                &std::env::current_dir().unwrap(),
            )
        })
        .await
        .unwrap()
        .unwrap();
        let project = ycoding_schema::project::Id::new(repository.id).unwrap();
        let location = ycoding_schema::location::Ref {
            directory: ycoding_schema::schema::AbsolutePath::new(
                repository.directory.to_str().unwrap(),
            )
            .unwrap(),
            workspace_id: None,
        };
        let now = chrono::Utc::now().timestamp_millis();
        trial
            .record_project(
                Project {
                    id: project.as_lossless().clone(),
                    worktree: location.directory.as_lossless().clone(),
                    vcs: repository.vcs.map(|vcs| vcs.kind.as_str().into()),
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: now,
                    time_updated: now,
                    time_initialized: None,
                    sandboxes: Vec::new(),
                    commands: None,
                },
                None,
            )
            .await
            .unwrap();
        let created = trial
            .create(NewEvent {
                id: crate::platform::identifier("evt_").unwrap().into(),
                aggregate_id: id.as_lossless().clone(),
                created: now,
                type_: "session.created.2".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", &id)
                    .field("projectID", &project)
                    .field("scope", &session::Scope::Bound)
                    .field("location", &location)
                    .field("title", "Harness² local refinement")
                    .field("created", &(now as f64))
                    .finish(),
            })
            .await
            .unwrap();
        (store, trial, created)
    }

    #[compio::test]
    async fn refinement_shares_committed_session_state_without_booting_read_maintenance() {
        let (store, trial, created) = refinement_session().await;
        let id = created.id.clone();
        assert_eq!(trial.get_async(&id).await.unwrap(), Some(created));
        assert!(
            trial
                .change(&id, crate::session::lifecycle::Change::Archive)
                .await
                .unwrap()
        );
        assert!(trial.get_cached(&id).unwrap().unwrap().archived);
        assert!(trial.pipeline.sync().await.is_err());
        assert!(trial.pipeline.reconcile_directories().await.is_err());
        assert!(trial.pipeline.workspaces().unwrap().is_none());
        let ordinary = Service::new(store.client());
        assert!(Arc::ptr_eq(&ordinary.index, &trial.index));
        assert!(Arc::ptr_eq(
            &ordinary.pipeline,
            &ReadPipeline::for_client(&store.client())
        ));
        assert!(
            !Arc::ptr_eq(&ordinary.pipeline, &trial.pipeline),
            "trial attached the ordinary projection worker"
        );
        assert!(trial.pipeline.workspaces().unwrap().is_none());
        assert!(ordinary.get_cached(&id).unwrap().unwrap().archived);
        assert!(
            trial
                .change(&id, crate::session::lifecycle::Change::RemoveFromWorkspace)
                .await
                .unwrap()
        );
        let archived = ordinary.get_cached_async(&id).await.unwrap().unwrap();
        assert!(archived.archived && archived.removed.is_some());
        assert_eq!(
            trial.get_async(&id).await.unwrap().as_ref(),
            Some(&archived.info)
        );
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn async_point_lookup_reuses_the_index_and_rejects_a_closed_store() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let absent = session::Id::new("ses_missing").unwrap();
        let indexed = service.get_cached(&id).unwrap().unwrap();
        let read = service
            .get_cached_async(&id)
            .now_or_never()
            .expect("healthy lookup yielded")
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&indexed, &read));
        assert!(matches!(
            service.get_async(&absent).now_or_never(),
            Some(Ok(None))
        ));
        store.shutdown().unwrap();
        for key in [&id, &absent] {
            assert!(matches!(
                service.get_cached_async(key).await,
                Err(Error::Closed)
            ));
        }
    }
}
