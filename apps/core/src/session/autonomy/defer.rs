use super::{Error, ExecutionMode, Service, State};
use crate::{
    platform::keep_awake,
    session::{family, key, pending, projector, store},
};
use maitake_sync::{OwnedMutexGuard, blocking::DefaultMutex};
use std::{
    collections::BTreeMap,
    future::Future,
    ops::Bound,
    sync::{Arc, Mutex, OnceLock, Weak},
};
use ycoding_schema::{
    JsonValue, LosslessString, ObjectEncoder, session, stringify_json, usage_anchor,
};
use ycoding_store::{
    Client, Snapshot, TableSpec,
    session::{NewEvent, SessionTable},
};

const DEFERRED: &str = "Defer is on. Unresolved requests go to the review box without waiting for user input. Continue independent work under the current autonomy modes; do not guess outcomes or retry deferred actions. A keep-awake hold is requested for this Session family; on battery it drains the battery and a closed lid traps heat.";
const INTERACTIVE: &str = "Defer is off. Unresolved requests return to the decision surface under the current autonomy modes. Existing review items retain their current settlement paths.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    User,
    Subagent,
    Plugin,
    Review,
    Runtime,
}

type Locks = BTreeMap<(&'static str, LosslessString), Weak<maitake_sync::Mutex<()>>>;

struct Shared {
    locks: Mutex<Locks>,
    awake: Mutex<Option<keep_awake::Service>>,
}

impl Shared {
    async fn lock(
        &self,
        kind: &'static str,
        id: &LosslessString,
    ) -> OwnedMutexGuard<(), DefaultMutex> {
        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(|error| error.into_inner());
            locks.retain(|_, lock| lock.strong_count() > 0);
            let key = (kind, id.clone());
            match locks.get(&key).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(maitake_sync::Mutex::new(()));
                    locks.insert(key, Arc::downgrade(&lock));
                    lock
                }
            }
        };
        lock.lock_owned().await
    }

    fn awake(&self) -> Option<keep_awake::Service> {
        self.awake
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

fn shared(client: &Client) -> Arc<Shared> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<usize, Weak<Shared>>>> = OnceLock::new();
    let mut registry = REGISTRY
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    registry.retain(|_, shared| shared.strong_count() > 0);
    let identity = std::ptr::from_ref(client.metadata()).addr();
    if let Some(shared) = registry.get(&identity).and_then(Weak::upgrade) {
        return shared;
    }
    let shared = Arc::new(Shared {
        locks: Mutex::default(),
        awake: Mutex::default(),
    });
    registry.insert(identity, Arc::downgrade(&shared));
    let retained = shared.clone();
    client.observe_shutdown(move || drop(retained)).detach();
    shared
}

pub(crate) async fn inbox(client: &Client, id: &session::Id) -> OwnedMutexGuard<(), DefaultMutex> {
    shared(client).lock("inbox", id.as_lossless()).await
}

pub(crate) async fn release_removed(client: &Client, removed: &[LosslessString]) {
    if let Some(awake) = shared(client).awake() {
        for id in removed {
            awake.release(&hold_key(id)).await;
        }
    }
}

async fn detached<T: Send + 'static>(
    future: impl Future<Output = Result<T, Error>> + Send + 'static,
) -> Result<T, Error> {
    let priority = crate::exec::WritePriority::current();
    let (tx, rx) = futures_channel::oneshot::channel();
    crate::exec::spawn(crate::exec::with_write_priority(priority, async move {
        let _ = tx.send(future.await);
    }))
    .detach();
    rx.await
        .map_err(|_| ycoding_store::Error::Rejected("autonomy task failed"))?
}

impl Service {
    pub fn with_keep_awake(self, awake: keep_awake::Service) -> Self {
        *shared(&self.client)
            .awake
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(awake);
        self
    }

    pub fn root(&self, id: &session::Id) -> Result<session::Id, Error> {
        let snapshot = self.client.control_snapshot()?;
        let root = family::root(&mut family::Reader::Snapshot(&snapshot), id.as_lossless())?
            .ok_or_else(|| Error::NotFound(id.clone()))?;
        session::Id::new(root)
            .map_err(|error| Error::Store(ycoding_store::Error::Record(Box::new(error))))
    }

    async fn root_async(&self, id: &session::Id) -> Result<session::Id, Error> {
        let service = self.clone();
        let id = id.clone();
        crate::exec::spawn_blocking(move || service.root(&id))
            .await
            .map_err(|_| {
                Error::Store(ycoding_store::Error::Rejected("autonomy root read failed"))
            })?
    }

    pub async fn set_defer(&self, id: &session::Id, deferred: bool) -> Result<State, Error> {
        let service = self.clone();
        let id = id.clone();
        detached(async move {
            let root = service.root_async(&id).await?;
            let _family = shared(&service.client)
                .lock("family", root.as_lossless())
                .await;
            service.transition(&root, deferred).await?;
            service.get_async(&id).await
        })
        .await
    }

    pub async fn set_execution(
        &self,
        id: &session::Id,
        mode: ExecutionMode,
    ) -> Result<State, Error> {
        let service = self.clone();
        let id = id.clone();
        detached(async move {
            let root = service.root_async(&id).await?;
            let _family = shared(&service.client)
                .lock("family", root.as_lossless())
                .await;
            service.transition_execution(&root, mode).await?;
            service.get_async(&id).await
        })
        .await
    }

    pub async fn rehydrate(&self) -> Result<(), Error> {
        struct RehydrateRow {
            in_flight_goal: Option<(session::Id, u64)>,
            deferred_root: Option<LosslessString>,
        }
        let awake = shared(&self.client).awake();
        let has_awake = awake.is_some();
        let client = self.client.clone();
        let rows = crate::exec::spawn_blocking(
            move || -> Result<Vec<RehydrateRow>, ycoding_store::Error> {
                let snapshot = client.snapshot()?;
                let mut after = None;
                let mut collected = Vec::new();
                loop {
                    let page = snapshot.scan::<SessionTable>(
                        after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                        Bound::Unbounded,
                        128,
                    )?;
                    let Some(last) = page.last() else {
                        return Ok(collected);
                    };
                    after = Some(SessionTable::primary_key(last));
                    for row in page {
                        let state = State::read(row.autonomy.as_ref());
                        let in_flight_goal = state
                            .goal_request
                            .as_ref()
                            .filter(|request| request.status.in_flight())
                            .and_then(|request| {
                                session::Id::new(row.id.clone())
                                    .ok()
                                    .map(|id| (id, request.generation))
                            });
                        let deferred_root = (has_awake
                            && row.parent_id.as_ref().is_none_or(LosslessString::is_empty)
                            && state.is_deferred())
                        .then_some(row.id);
                        if in_flight_goal.is_some() || deferred_root.is_some() {
                            collected.push(RehydrateRow {
                                in_flight_goal,
                                deferred_root,
                            });
                        }
                    }
                }
            },
        )
        .await
        .map_err(|_| ycoding_store::Error::Rejected("autonomy rehydrate scan failed"))??;
        for row in rows {
            if let Some((id, generation)) = row.in_flight_goal {
                self.goal_progress(
                    &id,
                    generation,
                    super::RequestStatus::Failed(super::RequestFailure::Interrupted),
                )
                .await?;
            }
            if let Some(awake) = &awake
                && let Some(id) = row.deferred_root
            {
                awake.hold(&hold_key(&id)).await;
            }
        }
        Ok(())
    }

    pub async fn admit(
        &self,
        sessions: &store::Service,
        request: pending::Request,
        caused_by: Option<usage_anchor::Ref>,
        origin: Origin,
    ) -> Result<pending::Admitted, Error> {
        self.admit_checked(sessions, request, caused_by, origin, None, None)
            .await
    }

    pub(crate) async fn admit_checked(
        &self,
        sessions: &store::Service,
        request: pending::Request,
        caused_by: Option<usage_anchor::Ref>,
        _origin: Origin,
        admission: Option<pending::CheckedAdmission>,
        command_cue: Option<super::super::runner::InputCue>,
    ) -> Result<pending::Admitted, Error> {
        let service = self.clone();
        let sessions = sessions.clone();
        detached(async move {
            let shared = shared(&service.client);
            let _inbox = shared.lock("inbox", request.session_id.as_lossless()).await;
            let session = request.session_id.clone();
            let admitted = sessions
                .admit_input_checked(request, caused_by, admission)
                .await?;
            if admitted.fresh
                && let Ok(message) =
                    ycoding_schema::session_message::Id::new(admitted.pending.id.clone())
            {
                let mut cues = super::super::runner::command_cues()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let key = (
                    session,
                    message,
                    admitted.pending.admitted_seq,
                    admitted.pending.time_created,
                );
                cues.remove(&key);
                if let Some(cue) = command_cue {
                    cues.insert(key, cue);
                }
            }
            Ok(admitted)
        })
        .await
    }

    async fn transition_execution(
        &self,
        root: &session::Id,
        mode: ExecutionMode,
    ) -> Result<(), Error> {
        let id = root.as_lossless().clone();
        let changed = self
            .client
            .submit(move |tx| {
                let Some(mut row) = tx.get::<SessionTable>(&key(&id))? else {
                    return Err(ycoding_store::Error::Domain {
                        kind: "not_found",
                        message: "Session not found",
                    });
                };
                let before = State::read(row.autonomy.as_ref());
                let Some(after) = before.set_execution(mode) else {
                    return Ok(false);
                };
                let mode_changed = before.execution_mode() != after.execution_mode();
                let now = chrono::Utc::now().timestamp_millis();
                row.autonomy = Some(after.encode());
                let members = family::members(&mut family::Reader::Transaction(&mut *tx), &id)?;
                for member in members {
                    let changed = if member == id {
                        row.clone()
                    } else {
                        tx.get::<SessionTable>(&key(&member))?
                            .ok_or(ycoding_store::Error::Rejected("family member disappeared"))?
                    };
                    let state = State::read(changed.autonomy.as_ref());
                    super::service::publish_state(tx, &changed, &state, now, mode_changed)?;
                    if mode_changed {
                        projector::append(
                            tx,
                            &NewEvent {
                                id: projector::random_event_id()?.as_lossless().clone(),
                                aggregate_id: member.clone(),
                                created: now,
                                type_: "session.context.observed.1".into(),
                                data: ObjectEncoder::new()
                                    .field("sessionID", &member)
                                    .field("source", "session-state")
                                    .field("text", mode.notice())
                                    .finish(),
                            },
                        )?;
                    }
                }
                Ok(true)
            })?
            .await?;
        if changed {
            self.notify_tree(root);
        }
        Ok(())
    }

    async fn transition(&self, root: &session::Id, deferred: bool) -> Result<(), Error> {
        let id = root.as_lossless().clone();
        let changed = self
            .client
            .submit(move |tx| {
                let Some(mut row) = tx.get::<SessionTable>(&key(&id))? else {
                    return Err(ycoding_store::Error::Domain {
                        kind: "not_found",
                        message: "Session not found",
                    });
                };
                let Some(after) = State::read(row.autonomy.as_ref()).set_defer(deferred) else {
                    return Ok(false);
                };
                let now = chrono::Utc::now().timestamp_millis();
                row.autonomy = Some(after.encode());
                let members = family::members(&mut family::Reader::Transaction(&mut *tx), &id)?;
                for member in members {
                    let changed = if member == id {
                        row.clone()
                    } else {
                        tx.get::<SessionTable>(&key(&member))?
                            .ok_or(ycoding_store::Error::Rejected("family member disappeared"))?
                    };
                    let mut state = State::read(changed.autonomy.as_ref());
                    if let Some(request) = state.goal_request.as_mut()
                        && request.status.in_flight()
                    {
                        request.status =
                            super::RequestStatus::Failed(super::RequestFailure::Superseded);
                    }
                    super::service::publish_state(tx, &changed, &state, now, true)?;
                    projector::append(
                        tx,
                        &NewEvent {
                            id: projector::random_event_id()?.as_lossless().clone(),
                            aggregate_id: member.clone(),
                            created: now,
                            type_: "session.context.observed.1".into(),
                            data: ObjectEncoder::new()
                                .field("sessionID", &member)
                                .field("source", "session-state")
                                .field("text", if deferred { DEFERRED } else { INTERACTIVE })
                                .finish(),
                        },
                    )?;
                }
                Ok(true)
            })?
            .await?;
        if changed {
            self.notify_tree(root);
        }
        if changed && let Some(awake) = shared(&self.client).awake() {
            let key = hold_key(root.as_lossless());
            if deferred {
                awake.hold(&key).await;
            } else {
                awake.release(&key).await;
            }
        }
        Ok(())
    }
}

fn hold_key(id: &LosslessString) -> String {
    stringify_json(&JsonValue::String(id.clone()))
}

pub(super) fn deferred_in(snapshot: &Snapshot, id: &session::Id) -> Result<bool, Error> {
    let root = family::root(&mut family::Reader::Snapshot(snapshot), id.as_lossless())?
        .ok_or_else(|| Error::NotFound(id.clone()))?;
    Ok(root_deferred(snapshot, &root)?)
}

pub(crate) fn root_deferred(
    snapshot: &Snapshot,
    root: &LosslessString,
) -> Result<bool, ycoding_store::Error> {
    Ok(snapshot
        .get::<SessionTable>(&key(root))?
        .is_some_and(|row| State::read(row.autonomy.as_ref()).is_deferred()))
}

pub(super) fn execution_in(
    snapshot: &Snapshot,
    id: &session::Id,
) -> Result<Option<ExecutionMode>, Error> {
    let root = family::root(&mut family::Reader::Snapshot(snapshot), id.as_lossless())?
        .ok_or_else(|| Error::NotFound(id.clone()))?;
    Ok(snapshot
        .get::<SessionTable>(&key(&root))?
        .and_then(|row| State::read(row.autonomy.as_ref()).execution))
}
