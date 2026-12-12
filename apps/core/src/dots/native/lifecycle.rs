use super::{Error, Host, RemovalLease};
use crate::{
    dots::Admission,
    session::{self as sessions, key},
};
use std::{collections::BTreeSet, ops::Bound, sync::Arc};
use ycoding_schema::{
    LosslessString, ObjectEncoder, location, model, schema::AbsolutePath, session,
};
use ycoding_store::{
    project::{DirectoryTable, ProjectTable},
    session::{NewEvent, SequenceTable, SessionTable},
};

#[derive(Clone)]
pub struct Lifecycle {
    host: Host,
    admission: Admission,
}

impl Lifecycle {
    pub(super) fn new(host: Host, admission: Admission) -> Self {
        Self { host, admission }
    }

    pub async fn create(
        &self,
        id: session::Id,
        directory: &str,
        title: Option<&str>,
        model: Option<model::Ref>,
    ) -> Result<session::Info, Error> {
        if self.admission.gate.root.is_some() {
            return Err(Error::Unavailable);
        }
        let location = location::Ref {
            directory: AbsolutePath::new(directory).map_err(|_| Error::InvalidInput)?,
            workspace_id: None,
        };
        self.admission
            .validate_async(&self.host.0.options.sessions, None)
            .await
            .map_err(|_| Error::Unavailable)?;
        let model = match model {
            Some(model) => Some(super::normalized_model(
                self.host
                    .0
                    .options
                    .backend
                    .validate_model(location, super::normalized_model(model)?)
                    .await?,
            )?),
            None => None,
        };
        let gate = self.admission.gate.clone();
        let result_id = id.clone();
        let directory = directory.to_owned();
        let title = title.unwrap_or("Native Session").to_owned();
        self.host
            .0
            .options
            .client
            .submit(move |tx| {
                gate.with(tx, None, |tx| {
                    if let Some(existing) = tx.get::<SessionTable>(&key(id.as_lossless()))? {
                        if existing.parent_id.is_some()
                            || existing.directory.as_str() != Some(directory.as_str())
                        {
                            return Err(crate::dots::authority::unavailable());
                        }
                        return Ok(());
                    }
                    let directories =
                        tx.scan::<DirectoryTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)?;
                    let projects =
                        tx.scan::<ProjectTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)?;
                    let project_id = projects
                        .iter()
                        .find(|project| {
                            project.worktree.as_str() == Some(&directory)
                                || directories.iter().any(|entry| {
                                    entry.project_id == project.id
                                        && entry.directory.as_str() == Some(&directory)
                                })
                        })
                        .map(|project| project.id.clone())
                        .ok_or_else(crate::dots::authority::unavailable)?;
                    let now = chrono::Utc::now().timestamp_millis();
                    sessions::projector::append(
                        tx,
                        &NewEvent {
                            id: sessions::projector::random_event_id()?
                                .as_lossless()
                                .clone(),
                            aggregate_id: id.as_lossless().clone(),
                            created: now,
                            type_: "session.created.2".into(),
                            data: ObjectEncoder::new()
                                .field("sessionID", &id)
                                .field("projectID", &project_id)
                                .field("scope", &session::Scope::Bound)
                                .field(
                                    "location",
                                    &ObjectEncoder::new()
                                        .field("directory", directory.as_str())
                                        .finish(),
                                )
                                .field("title", title.as_str())
                                .optional("model", &model)
                                .field("origin", &session::Origin::DotsExecutor)
                                .field("created", &(now as f64))
                                .finish(),
                        },
                    )
                    .map(|_| ())
                })
            })
            .map_err(|_| Error::Unavailable)?
            .await
            .map_err(|_| Error::Unavailable)?;
        self.session(&result_id).await
    }

    pub async fn rename(&self, root: &session::Id, title: &str) -> Result<(), Error> {
        if crate::dots::access::trim_units(&title.encode_utf16().collect::<Vec<_>>()).is_empty() {
            return Err(Error::InvalidInput);
        }
        let gate = self.root_gate(root).await?;
        let root = root.clone();
        let title = LosslessString::from(title);
        self.host
            .0
            .options
            .client
            .submit(move |tx| {
                gate.with(tx, Some(&root), |tx| {
                    sessions::projector::append(
                        tx,
                        &NewEvent {
                            id: sessions::projector::random_event_id()?
                                .as_lossless()
                                .clone(),
                            aggregate_id: root.as_lossless().clone(),
                            created: chrono::Utc::now().timestamp_millis(),
                            type_: "session.renamed.1".into(),
                            data: ObjectEncoder::new()
                                .field("sessionID", &root)
                                .field("title", &title)
                                .finish(),
                        },
                    )
                    .map(|_| ())
                })
            })
            .map_err(|_| Error::Unavailable)?
            .await
            .map_err(|_| Error::Unavailable)
    }

    pub async fn archive(&self, root: &session::Id) -> Result<(), Error> {
        let gate = self.root_gate(root).await?;
        let target = root.clone();
        self.host
            .0
            .options
            .client
            .submit(move |tx| {
                gate.with(tx, Some(&target), |tx| {
                    sessions::projector::append(
                        tx,
                        &NewEvent {
                            id: sessions::projector::random_event_id()?
                                .as_lossless()
                                .clone(),
                            aggregate_id: target.as_lossless().clone(),
                            created: chrono::Utc::now().timestamp_millis(),
                            type_: "session.archived.2".into(),
                            data: ObjectEncoder::new().field("sessionID", &target).finish(),
                        },
                    )
                    .map(|_| ())
                })
            })
            .map_err(|_| Error::Unavailable)?
            .await
            .map_err(|_| Error::Unavailable)
    }

    pub async fn unarchive(&self, root: &session::Id) -> Result<session::Info, Error> {
        let gate = self.root_gate(root).await?;
        let target = root.clone();
        self.host
            .0
            .options
            .client
            .submit(move |tx| {
                gate.with(tx, None, |tx| {
                    let row = tx
                        .get::<SessionTable>(&key(target.as_lossless()))?
                        .ok_or_else(crate::dots::authority::unavailable)?;
                    if row
                        .parent_id
                        .as_ref()
                        .is_some_and(|parent| !parent.is_empty())
                        || tx
                            .get::<SequenceTable>(&key(target.as_lossless()))?
                            .is_some_and(|sequence| sequence.owner_id.is_some())
                    {
                        return Err(crate::dots::authority::unavailable());
                    }
                    if row.time_archived.is_none() {
                        return Ok(());
                    }
                    sessions::projector::append(
                        tx,
                        &NewEvent {
                            id: sessions::projector::random_event_id()?
                                .as_lossless()
                                .clone(),
                            aggregate_id: target.as_lossless().clone(),
                            created: chrono::Utc::now().timestamp_millis(),
                            type_: "session.unarchived.2".into(),
                            data: ObjectEncoder::new().field("sessionID", &target).finish(),
                        },
                    )
                    .map(|_| ())
                })
            })
            .map_err(|_| Error::Unavailable)?
            .await
            .map_err(|_| Error::Unavailable)?;
        self.session(root).await
    }

    pub async fn remove(&self, root: &session::Id) -> Result<(), Error> {
        let gate = self.root_gate(root).await?;
        self.admission
            .validate_async(&self.host.0.options.sessions, Some(root))
            .await
            .map_err(|_| Error::Unavailable)?;
        let lease: Arc<dyn RemovalLease> = Arc::from(
            self.host
                .0
                .options
                .backend
                .retire_root(root.clone(), self.admission.clone())
                .await?,
        );
        let held = lease.clone();
        let target = root.clone();
        self.host
            .0
            .options
            .client
            .submit(move |tx| {
                gate.with(tx, None, |tx| {
                    let row = tx
                        .get::<SessionTable>(&key(target.as_lossless()))?
                        .ok_or_else(crate::dots::authority::unavailable)?;
                    if row
                        .parent_id
                        .as_ref()
                        .is_some_and(|parent| !parent.is_empty())
                    {
                        return Err(crate::dots::authority::unavailable());
                    }
                    let members = {
                        let mut reader = sessions::family::Reader::Transaction(&mut *tx);
                        sessions::family::members(&mut reader, target.as_lossless())?
                    };
                    let expected: BTreeSet<_> = held
                        .members()
                        .iter()
                        .map(|member| member.as_lossless().clone())
                        .collect();
                    let current: BTreeSet<_> = members.iter().cloned().collect();
                    if !held.is_current() || current != expected {
                        return Err(crate::dots::authority::unavailable());
                    }
                    for member in &members {
                        if tx.get::<SessionTable>(&key(member))?.is_none()
                            || tx
                                .get::<SequenceTable>(&key(member))?
                                .is_some_and(|sequence| sequence.owner_id.is_some())
                        {
                            return Err(crate::dots::authority::unavailable());
                        }
                    }
                    let created = chrono::Utc::now().timestamp_millis();
                    for member in members.iter().rev() {
                        sessions::projector::append(
                            tx,
                            &NewEvent {
                                id: sessions::projector::random_event_id()?
                                    .as_lossless()
                                    .clone(),
                                aggregate_id: member.clone(),
                                created,
                                type_: "session.deleted.2".into(),
                                data: ObjectEncoder::new().field("sessionID", member).finish(),
                            },
                        )?;
                    }
                    Ok(())
                })
            })
            .map_err(|_| Error::Unavailable)?
            .await
            .map_err(|_| Error::Unavailable)?;
        drop(lease);
        Ok(())
    }

    async fn root_gate(&self, root: &session::Id) -> Result<crate::dots::authority::Gate, Error> {
        if self.admission.gate.root.as_ref() != Some(root) {
            return Err(Error::Unavailable);
        }
        self.admission
            .validate_async(&self.host.0.options.sessions, None)
            .await
            .map_err(|_| Error::Unavailable)?;
        Ok(self.admission.gate.clone())
    }

    async fn session(&self, id: &session::Id) -> Result<session::Info, Error> {
        self.host
            .0
            .options
            .sessions
            .get_async(id)
            .await
            .map_err(|_| Error::Unavailable)?
            .ok_or(Error::Unavailable)
    }
}
