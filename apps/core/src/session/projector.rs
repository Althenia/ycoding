use super::{key, store::Service};
use ycoding_schema::{
    DecodeError, DomainDecode, DomainEncode, JsonObject, JsonPath, JsonValue, LosslessString,
    ObjectDecoder, ObjectEncoder, event, session_event, session_message, session_pending,
};
use ycoding_store::{
    Client, Error, Write,
    session::{
        self as tables, ContextState, ContextStateTable, Document, Event, Message, MessageTable,
        NewEvent, Pending, PendingTable, Revision, RevisionTable, Session, SessionTable,
    },
};

const SPACE_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
#[error("{boundary}: no durable definition for {kind} (schema version {version})")]
struct EventLookupError {
    boundary: &'static str,
    kind: Box<str>,
    version: i64,
    #[source]
    source: DecodeError,
}

pub fn decode(event: &Event) -> Result<session_event::DurableEvent, Error> {
    decode_record(event, "stored Session event")
}

fn decode_record(
    event: &Event,
    boundary: &'static str,
) -> Result<session_event::DurableEvent, Error> {
    let (name, version_text) = event
        .type_
        .as_str()
        .and_then(|value| value.rsplit_once('.'))
        .ok_or(Error::Rejected("invalid versioned Session event"))?;
    let version: i64 = version_text
        .parse()
        .map_err(|_| Error::Rejected("invalid Session event version"))?;
    session_event::DurableEvent::decode(
        &ObjectEncoder::new()
            .field("id", &event.id)
            .field("created", &(event.created as f64))
            .field("type", name)
            .field(
                "durable",
                &ObjectEncoder::new()
                    .field("aggregateID", &event.aggregate_id)
                    .field("seq", &(event.seq as f64))
                    .field("version", &(version as f64))
                    .finish(),
            )
            .field("data", &event.data)
            .finish(),
    )
    .map_err(|error| {
        if error.kind == session_event::UNKNOWN_TYPE_OR_VERSION
            && name.len() <= 64
            && name.strip_prefix("session.").is_some_and(|suffix| {
                suffix.split('.').all(|segment| {
                    segment.len() <= 24
                        && segment.split('-').all(|part| {
                            !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_lowercase())
                        })
                })
            })
            && event::Version::new(version).is_ok()
            && version_text == version.to_string()
        {
            return Error::Record(Box::new(EventLookupError {
                boundary,
                kind: name.into(),
                version,
                source: error,
            }));
        }
        record_error(error)
    })
}

impl Service {
    pub async fn publish(&self, event: NewEvent) -> Result<Event, Error> {
        if records_running_work(&event) {
            return self.publish_closing(event).await;
        }
        self.client.submit(move |tx| append(tx, &event))?.await
    }

    pub(crate) async fn publish_closing(&self, event: NewEvent) -> Result<Event, Error> {
        closing_write(&self.client, move |tx| append(tx, &event)).await
    }

    pub(crate) fn enqueue(&self, event: NewEvent) -> Result<ycoding_store::Receipt<Event>, Error> {
        if records_running_work(&event) {
            return self
                .client
                .submit_closing_owned(move |tx| append(tx, &event));
        }
        self.client
            .submit_owned(move |tx| append(tx, &event), |_| {})
    }

    pub async fn create(&self, event: NewEvent) -> Result<ycoding_schema::session::Info, Error> {
        self.create_with_binding(event, None).await
    }

    pub(crate) async fn create_with_binding(
        &self,
        event: NewEvent,
        binding: Option<session_event::ProfileBinding>,
    ) -> Result<ycoding_schema::session::Info, Error> {
        if event.type_.as_str() != Some("session.created.2") {
            return Err(Error::Rejected("create requires session.created.2"));
        }
        let row = self
            .client
            .submit(move |tx| {
                if let Some(row) = tx.get::<SessionTable>(&key(&event.aggregate_id))? {
                    return Ok(row);
                }
                append(tx, &event)?;
                if let Some(binding) = binding {
                    bind_profile(tx, &event, &binding)?;
                }
                tx.get::<SessionTable>(&key(&event.aggregate_id))?
                    .ok_or(Error::Rejected("created Session missing"))
            })?
            .await?;
        super::info::from_row(&row)
    }
}

pub(super) fn bind_profile(
    tx: &mut Write<'_>,
    created: &NewEvent,
    binding: &session_event::ProfileBinding,
) -> Result<Event, Error> {
    append(
        tx,
        &NewEvent {
            id: random_event_id()?.as_lossless().clone(),
            aggregate_id: created.aggregate_id.clone(),
            created: created.created,
            type_: "session.profile.bound.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", &created.aggregate_id)
                .field("binding", binding)
                .finish(),
        },
    )
}

pub(crate) async fn closing_write<R, F>(client: &Client, operation: F) -> Result<R, Error>
where
    R: Send + 'static,
    F: Fn(&mut Write<'_>) -> Result<R, Error> + Clone + Send + 'static,
{
    let mut waiting = None;
    loop {
        match client.submit_closing(operation.clone())?.await {
            Err(Error::DiskFull) if !client.space_waits_stopped() => {
                waiting.get_or_insert_with(|| client.space_wait());
                crate::exec::sleep(SPACE_RETRY).await;
            }
            result => return result,
        }
    }
}

fn records_running_work(event: &NewEvent) -> bool {
    event
        .type_
        .as_str()
        .and_then(|kind| kind.rsplit_once('.'))
        .is_some_and(|(kind, _)| {
            matches!(
                kind,
                "session.text.started"
                    | "session.text.ended"
                    | "session.reasoning.started"
                    | "session.reasoning.ended"
                    | "session.tool.input.started"
                    | "session.tool.input.ended"
                    | "session.tool.called"
                    | "session.tool.success"
                    | "session.tool.failed"
                    | "session.step.failed"
                    | "session.provider.request.recorded"
                    | "session.execution.failed"
                    | "session.execution.interrupted"
            )
        })
}

pub(crate) fn append(tx: &mut Write<'_>, event: &NewEvent) -> Result<Event, Error> {
    publish_record(tx, event, None)
}

pub(crate) fn append_invocation(tx: &mut Write<'_>, event: &NewEvent) -> Result<(), Error> {
    let path = JsonPath::default();
    let object = ObjectDecoder::new(&event.data, &path).map_err(record_error)?;
    let assistant: session_message::Id =
        object.field("assistantMessageID").map_err(record_error)?;
    let call: LosslessString = object.field("callID").map_err(record_error)?;
    let invocation: ycoding_schema::tool_invocation::Settled =
        object.field("invocation").map_err(record_error)?;
    let row = tx
        .get::<MessageTable>(&key(assistant.as_lossless()))?
        .filter(|row| row.session_id == event.aggregate_id)
        .ok_or(Error::Rejected(
            "Invocation assistant is not owned by Session",
        ))?;
    let session_message::Info::Assistant(assistant) = row.info()? else {
        return Err(Error::Rejected("Invocation message is not an assistant"));
    };
    let tool = assistant
        .content
        .iter()
        .rev()
        .find_map(|part| match part {
            session_message::AssistantContent::Tool(tool) if tool.id == call => Some(tool),
            _ => None,
        })
        .filter(|tool| tool.name.as_str() == Some("execute"))
        .ok_or(Error::Rejected("Invocation outer tool is not execute"))?;
    let structured = match &tool.state {
        session_message::ToolState::Running(state) => Some(&state.structured),
        session_message::ToolState::Completed(state) => Some(&state.structured),
        session_message::ToolState::Error(state) => Some(&state.structured),
        session_message::ToolState::Streaming(_) => None,
    };
    if let Some(JsonValue::Array(calls)) =
        structured.and_then(|state| state.get(&"toolCalls".into()))
    {
        for call in calls {
            if let Ok(previous) = ycoding_schema::tool_invocation::Settled::decode(call)
                && previous.id == invocation.id
            {
                return Ok(());
            }
        }
    }
    if !matches!(tool.state, session_message::ToolState::Running(_)) {
        return Err(Error::Rejected("Invocation outer tool is not running"));
    }
    append(tx, event)?;
    Ok(())
}

// Publication metadata is projected into read models but never stored with the event row.
pub(crate) fn append_with_metadata(
    tx: &mut Write<'_>,
    event: &NewEvent,
    metadata: JsonObject,
) -> Result<Event, Error> {
    publish_record(tx, event, Some(metadata))
}

fn publish_record(
    tx: &mut Write<'_>,
    event: &NewEvent,
    metadata: Option<JsonObject>,
) -> Result<Event, Error> {
    let sanitized;
    let event =
        if let Some(data) = super::provider_request::limit_timing(tx, &event.type_, &event.data)? {
            sanitized = NewEvent {
                data,
                ..event.clone()
            };
            &sanitized
        } else {
            event
        };
    let appended = tables::append(tx, event, None)?;
    let tables::Append::Appended(event) = appended else {
        return Err(tx.reject(Error::Rejected("new publication did not append")));
    };
    let mut decoded =
        decode_record(&event, "new Session event").map_err(|error| tx.reject(error))?;
    if metadata.is_some() {
        decoded.0.metadata = metadata;
    }
    fold_decoded(tx, &event, decoded).map_err(|error| tx.reject(error))?;
    if event.type_.as_str() == Some("session.task.updated.1") {
        super::orchestration::end_task_goal(tx, &event).map_err(|error| tx.reject(error))?;
    }
    Ok(event)
}

pub fn fold(tx: &mut Write<'_>, event: &Event) -> Result<(), Error> {
    if let Some(data) = super::provider_request::limit_timing(tx, &event.type_, &event.data)? {
        let sanitized = Event {
            data,
            ..event.clone()
        };
        return fold_decoded(tx, &sanitized, decode(&sanitized)?);
    }
    fold_decoded(tx, event, decode(event)?)
}

fn fold_decoded(
    tx: &mut Write<'_>,
    event: &Event,
    decoded: session_event::DurableEvent,
) -> Result<(), Error> {
    let data = decoded.0.data.encode();
    let path = JsonPath::default();
    let object = ObjectDecoder::new(&data, &path).map_err(record_error)?;
    let id: ycoding_schema::session::Id = object.field("sessionID").map_err(record_error)?;
    if id.as_lossless() != &event.aggregate_id {
        return Err(Error::Rejected(
            "Session event aggregate differs from sessionID",
        ));
    }
    if matches!(
        event.type_.as_str(),
        Some(
            "session.moved.1"
                | "session.revert.staged.1"
                | "session.revert.committed.1"
                | "session.archived.2"
                | "session.deleted.2"
                | "session.input.deleted.1"
        )
    ) || (event.type_.as_str() == Some("session.message.rated.1")
        && object
            .optional::<ycoding_schema::session_message::Rating>("rating")
            .map_err(record_error)?
            == Some(ycoding_schema::session_message::Rating::Down))
    {
        super::runner::success::revoke(tx, &event.aggregate_id, event.created)?;
    }
    if matches!(
        event.type_.as_str(),
        Some("session.moved.1" | "session.revert.committed.1" | "session.deleted.2")
    ) {
        for key in [
            super::runner::project_context::layout_key(&event.aggregate_id),
            super::runner::project_context::released_layout_key(&event.aggregate_id),
            super::runner::guidance::notes_key(&event.aggregate_id),
            super::runner::guidance::supplements_key(&event.aggregate_id),
        ] {
            ycoding_store::resources::remove_kv(tx, &key)?;
        }
    }
    match event.type_.as_str() {
        Some("session.autonomy.updated.1") => {
            let mut row =
                tx.get::<SessionTable>(&key(&event.aggregate_id))?
                    .ok_or(Error::Rejected(
                        "autonomy update requires an existing Session",
                    ))?;
            let revision: ycoding_schema::schema::NonNegativeInt =
                object.field("revision").map_err(record_error)?;
            let revision = revision.get();
            if revision > row.autonomy_revision {
                let state: JsonValue = object.field("state").map_err(record_error)?;
                let next = super::autonomy::State::read(Some(&state));
                if next.encode() != state {
                    return Err(Error::Rejected("invalid autonomy state"));
                }
                if next.goal.as_ref().and_then(|g| g.rework).unwrap_or(0)
                    > super::autonomy::State::read(row.autonomy.as_ref())
                        .goal
                        .and_then(|g| g.rework)
                        .unwrap_or(0)
                {
                    super::runner::success::revoke(tx, &event.aggregate_id, event.created)?;
                }
                row.autonomy = Some(state);
                row.autonomy_revision = revision;
                row.time_updated = event.created;
                SessionTable::put(tx, &row)?;
            }
        }
        Some("session.forked.2") => super::fork::apply(tx, event, &object)?,
        Some("session.file-change.recorded.1") => super::file_change::apply(tx, event, &object)?,
        Some("session.instructions.updated.2") => super::instruction_state::apply(tx, event)?,
        Some("session.created.2") => {
            let location: ycoding_schema::location::Ref =
                object.field("location").map_err(record_error)?;
            let parent: Option<ycoding_schema::session::Id> =
                object.optional("parentID").map_err(record_error)?;
            let permission: Option<ycoding_schema::permission::Ruleset> =
                object.optional("permissionCeiling").map_err(record_error)?;
            let mut seen = std::collections::BTreeSet::new();
            let permission = permission
                .unwrap_or_default()
                .into_iter()
                .filter(|rule| {
                    rule.effect.0.as_str() == Some("deny")
                        && seen.insert((rule.action.clone(), rule.resource.clone()))
                })
                .collect::<Vec<_>>();
            let created: ycoding_schema::schema::NonNegativeInt =
                object.field("created").map_err(record_error)?;
            let daybreak = parent
                .as_ref()
                .map(|id| tx.get::<SessionTable>(&key(id.as_lossless())))
                .transpose()?
                .flatten()
                .and_then(|row| row.daybreak);
            SessionTable::insert(
                tx,
                &Session {
                    id: event.aggregate_id.clone(),
                    project_id: object.field("projectID").map_err(record_error)?,
                    directory: location.directory.as_lossless().clone(),
                    workspace_id: location
                        .workspace_id
                        .as_ref()
                        .map(|id| id.as_lossless().clone()),
                    parent_id: parent.map(|id| id.as_lossless().clone()),
                    fork_session_id: None,
                    fork_message_id: None,
                    fork_seq: None,
                    path: object.optional("subpath").map_err(record_error)?,
                    title: object.field("title").map_err(record_error)?,
                    cost: 0.0,
                    tokens_input: 0,
                    tokens_output: 0,
                    tokens_reasoning: 0,
                    tokens_cache_read: 0,
                    tokens_cache_write: 0,
                    agent: object.optional("agent").map_err(record_error)?,
                    model: object
                        .optional::<ycoding_schema::model::Ref>("model")
                        .map_err(record_error)?
                        .as_ref()
                        .map(Document::from_domain)
                        .transpose()?,
                    permission: (!permission.is_empty())
                        .then(|| Document::from_domain(&permission))
                        .transpose()?,
                    daybreak,
                    profile_binding: None,
                    revert: None,
                    autonomy: None,
                    autonomy_revision: 0,
                    orchestration_revision: 0,
                    time_created: created.get(),
                    time_updated: created.get(),
                    time_active: None,
                    time_archived: None,
                    time_removed: None,
                    time_pinned: None,
                    time_suspended: None,
                    usage_pruned_through: None,
                    origin: object
                        .optional::<ycoding_schema::session_origin::Origin>("origin")
                        .map_err(record_error)?
                        .map(|origin| origin.as_str().into()),
                    scope: object
                        .optional::<ycoding_schema::session_scope::Scope>("scope")
                        .map_err(record_error)?
                        .unwrap_or(ycoding_schema::session_scope::Scope::Bound)
                        .as_str()
                        .into(),
                },
            )?;
            RevisionTable::insert(
                tx,
                &Revision {
                    session_id: event.aggregate_id.clone(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: created.get(),
                },
            )?;
            ContextStateTable::insert(
                tx,
                &ContextState {
                    session_id: event.aggregate_id.clone(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )?;
            if let Some(workspace) = &location.workspace_id
                && let Some(mut row) =
                    tx.get::<ycoding_store::project::WorkspaceTable>(&key(workspace.as_lossless()))?
            {
                row.time_used = event.created;
                ycoding_store::project::WorkspaceTable::put(tx, &row)?;
            }
        }
        Some("session.dots.instruction.rejected.1") => super::retired_input::apply(tx, event)?,
        Some("session.input.admitted.1") => {
            let input: session_pending::Message = object.field("input").map_err(record_error)?;
            let input_id: session_message::Id = object.field("inputID").map_err(record_error)?;
            if tx
                .get::<MessageTable>(&key(input_id.as_lossless()))?
                .is_some()
            {
                return Err(super::pending::conflict());
            }
            let (type_, data, delivery) = match input {
                session_pending::Message::User(input) => {
                    ("user", input.data.encode(), input.delivery.encode())
                }
                session_pending::Message::Synthetic(input) => {
                    ("synthetic", input.data.encode(), input.delivery.encode())
                }
            };
            let JsonValue::String(delivery) = delivery else {
                return Err(super::pending::conflict());
            };
            let pending = Pending {
                id: input_id.as_lossless().clone(),
                session_id: event.aggregate_id.clone(),
                type_: type_.into(),
                data,
                delivery: Some(delivery),
                admitted_seq: event.seq,
                time_created: event.created,
            };
            ycoding_store::session::AdmissionReceiptTable::insert(
                tx,
                &super::pending::receipt(
                    &pending,
                    object.optional("causedBy").map_err(record_error)?,
                )?,
            )?;
            PendingTable::insert(tx, &pending)?;
        }
        Some("session.input.edited.1") => {
            let input_id: session_message::Id = object.field("inputID").map_err(record_error)?;
            let revision: ycoding_schema::schema::PositiveInt =
                object.field("editRevision").map_err(record_error)?;
            let text: LosslessString = object.field("text").map_err(record_error)?;
            let mut pending = tx
                .get::<PendingTable>(&key(input_id.as_lossless()))?
                .ok_or_else(super::pending::conflict)?;
            if pending.session_id != event.aggregate_id
                || super::pending::edit_revision(&pending) != Some(revision.get() as u64 - 1)
                || text.as_str().is_none_or(|text| text.trim().is_empty())
            {
                return Err(super::pending::conflict());
            }
            let JsonValue::Object(data) = &mut pending.data else {
                return Err(super::pending::conflict());
            };
            data.insert("text".into(), JsonValue::String(text));
            data.insert("editRevision".into(), revision.encode());
            PendingTable::put(tx, &pending)?;
        }
        Some("session.input.promoted.1") => {
            let input_id: session_message::Id = object.field("inputID").map_err(record_error)?;
            let pending = tx
                .get::<PendingTable>(&key(input_id.as_lossless()))?
                .ok_or_else(super::pending::conflict)?;
            if pending.session_id != event.aggregate_id {
                return Err(super::pending::conflict());
            }
            super::voice::clear_wake_failure(tx, &pending)?;
            let JsonValue::Object(mut data) = pending.data else {
                return Err(super::pending::conflict());
            };
            data.remove(&"editRevision".into());
            data.insert(
                "time".into(),
                ObjectEncoder::new()
                    .field("created", &(event.created as f64))
                    .finish(),
            );
            let message = Message {
                id: pending.id,
                session_id: pending.session_id,
                type_: pending.type_,
                seq: event.seq,
                time_created: event.created,
                time_updated: event.created,
                data: JsonValue::Object(data),
            };
            message.info()?;
            tables::promote(tx, &message)?;
        }
        Some("session.input.deleted.1") => {
            let input_id: session_message::Id = object.field("inputID").map_err(record_error)?;
            let key = key(input_id.as_lossless());
            if tx.get::<MessageTable>(&key)?.is_some_and(|row| {
                row.session_id == event.aggregate_id && row.type_.as_str() == Some("user")
            }) {
                super::recall::replay::remove_prompt(
                    tx,
                    &event.aggregate_id,
                    input_id.as_lossless(),
                )?;
                ycoding_store::session::source_changed(tx, &event.aggregate_id, 0)?;
                tx.delete::<MessageTable>(&key)?;
            }
        }
        Some("session.input.withdrawn.1" | "session.input.steered.1") => {
            let input_id: session_message::Id = object.field("inputID").map_err(record_error)?;
            let mut pending = tx
                .get::<PendingTable>(&key(input_id.as_lossless()))?
                .ok_or_else(super::pending::conflict)?;
            let withdrawn = event.type_.as_str() == Some("session.input.withdrawn.1");
            if pending.session_id != event.aggregate_id
                || !(pending.type_.as_str() == Some("user")
                    || (withdrawn && super::voice::owns_pending(&pending)))
            {
                return Err(super::pending::conflict());
            }
            if withdrawn {
                super::voice::clear_wake_failure(tx, &pending)?;
                tx.delete::<PendingTable>(&key(input_id.as_lossless()))?;
            } else {
                pending.delivery = Some("steer".into());
                PendingTable::put(tx, &pending)?;
            }
        }
        Some(
            "session.renamed.1"
            | "session.daybreak.set.1"
            | "session.archived.2"
            | "session.unarchived.2"
            | "session.pinned.1"
            | "session.unpinned.1"
            | "session.revert.staged.1"
            | "session.revert.cleared.1"
            | "session.execution.started.1"
            | "session.execution.succeeded.1"
            | "session.execution.failed.1"
            | "session.execution.interrupted.1",
        ) => {
            let mut row = tx
                .get::<SessionTable>(&key(&event.aggregate_id))?
                .ok_or(Error::Rejected("Session not found"))?;
            if matches!(
                event.type_.as_str(),
                Some("session.revert.staged.1" | "session.revert.cleared.1")
            ) {
                super::revert::reject_while_finishing(tx, &event.aggregate_id)?;
            }
            match event.type_.as_str() {
                Some("session.daybreak.set.1") => {
                    row.daybreak = object
                        .optional::<ycoding_schema::model::Daybreak>("daybreak")
                        .map_err(record_error)?
                        .map(|daybreak| daybreak.0);
                    row.time_updated = event.created;
                }
                Some("session.renamed.1") => {
                    row.title = object.field("title").map_err(record_error)?;
                    row.time_updated = event.created;
                }
                Some("session.archived.2") => {
                    let removed = object
                        .optional::<bool>("removed")
                        .map_err(record_error)?
                        .unwrap_or(false);
                    row.time_archived.get_or_insert(event.created);
                    if removed {
                        row.time_removed.get_or_insert(event.created);
                    }
                }
                Some("session.unarchived.2") => {
                    row.time_archived = None;
                    row.time_removed = None;
                }
                Some("session.pinned.1") => row.time_pinned = Some(event.created),
                Some("session.unpinned.1") => row.time_pinned = None,
                Some("session.revert.staged.1") => super::revert::apply_staged(
                    &mut row,
                    &object.field("revert").map_err(record_error)?,
                    event.created,
                )?,
                Some("session.revert.cleared.1") => {
                    super::revert::apply_cleared(&mut row, event.created)
                }
                Some("session.execution.started.1") => {}
                _ => {
                    row.time_active = Some(
                        row.time_active
                            .map_or(event.created, |time| time.max(event.created)),
                    )
                }
            }
            SessionTable::put(tx, &row)?;
            if matches!(
                event.type_.as_str(),
                Some(
                    "session.execution.succeeded.1"
                        | "session.execution.failed.1"
                        | "session.execution.interrupted.1"
                )
            ) {
                super::message_updater::clear_current_retry(tx, event)?;
            }
        }
        Some("session.moved.1") => {
            let location: ycoding_schema::location::Ref =
                object.field("location").map_err(record_error)?;
            let mut row = tx
                .get::<SessionTable>(&key(&event.aggregate_id))?
                .ok_or(Error::Rejected("Session not found"))?;
            row.directory = location.directory.as_lossless().clone();
            row.workspace_id = location
                .workspace_id
                .as_ref()
                .map(|id| id.as_lossless().clone());
            if let Some(project) = object.optional("projectID").map_err(record_error)? {
                row.project_id = project;
            }
            if let Some(subpath) = object.optional("subpath").map_err(record_error)? {
                row.path = Some(subpath);
            }
            row.time_updated = event.created;
            SessionTable::put(tx, &row)?;
            super::recall::replay::remove(tx, &event.aggregate_id, |_| true)?;
            tx.delete::<ycoding_store::session::InstructionStateTable>(&key(&event.aggregate_id))?;
            super::transcript::epoch(tx, &event.aggregate_id, event.seq)?;
        }
        Some("session.revert.committed.1") => {
            super::revert::apply_committed(tx, event, &object.field("to").map_err(record_error)?)?;
            super::draft::retire_session(tx, &event.aggregate_id)?;
            super::transcript::epoch(tx, &event.aggregate_id, event.seq)?;
        }
        Some("session.message.rated.1") => super::reply::apply_rated(
            tx,
            event,
            &object.field("messageID").map_err(record_error)?,
            object.optional("rating").map_err(record_error)?,
        )?,
        Some("session.scenario.saved.1") => super::scenario::apply(tx, event)?,
        Some("session.task.updated.1" | "session.task.updated.2") => {
            super::orchestration::apply(tx, event, &decoded.0)?
        }
        Some("session.deleted.2") => {
            let id = ycoding_schema::session::Id::new(event.aggregate_id.clone())
                .map_err(record_error)?;
            super::fork::forget(tx, &id)?;
            super::revert::forget(tx, id.as_lossless())?;
            ycoding_store::resources::remove_kv(
                tx,
                &super::history::budget_key(&event.aggregate_id),
            )?;
            ycoding_store::resources::remove_kv(tx, &super::model_switch::intent_key(&id))?;
            ycoding_store::resources::remove_kv(
                tx,
                &super::orchestration::run_key(id.as_lossless()),
            )?;
            tx.delete::<ycoding_store::resources::KvTable>(&key(
                &super::question_settlement::pending_key(&id),
            ))?;
            tables::retire_values(
                tx,
                &event.aggregate_id,
                [
                    super::draft::session_prefix(&event.aggregate_id),
                    super::compaction_job::request_prefix(&event.aggregate_id),
                    ycoding_store::session::source_key(&event.aggregate_id),
                    super::scenario::session_prefix(&event.aggregate_id),
                    super::recall::replay::prefix(&event.aggregate_id).into(),
                    super::skill::automatic_prefix(&id).into(),
                ],
            )?;
            super::orchestration::delete_session(tx, &event.aggregate_id)?
        }
        Some("session.text.ended.1") => {
            super::message_updater::fold(tx, event, &decoded.0)?;
            super::draft::retire_text_event(tx, &event.aggregate_id, &object)?;
        }
        Some("session.retry.scheduled.1" | "session.step.rerouted.1") => {
            super::message_updater::fold(tx, event, &decoded.0)?;
            super::draft::retire_session(tx, &event.aggregate_id)?;
        }
        Some("session.step.started.1" | "session.step.ended.1" | "session.step.failed.1") => {
            super::message_updater::fold(tx, event, &decoded.0)?;
            if event.type_.as_str() != Some("session.step.started.1") {
                super::draft::retire_session(tx, &event.aggregate_id)?;
            }
            super::orchestration::mark_attempt(
                tx,
                &event.aggregate_id,
                event.type_.as_str() == Some("session.step.started.1"),
            )?
        }
        Some("session.skill.activated.1" | "session.skill.deactivated.1") => {
            super::skill_status::apply(tx, event, &decoded.0)?
        }
        Some("session.shell.started.1" | "session.shell.ended.1") => {
            super::shell::apply(tx, event, &decoded.0)?
        }
        Some(
            "session.provider.request.recorded.1"
            | "session.provider.request.recorded.2"
            | "session.provider.request.recorded.3",
        ) => super::provider_request::apply(tx, &object, &event.aggregate_id)?,
        Some("session.usage.recorded.1") => super::usage::apply(tx, &object, &event.aggregate_id)?,
        Some("session.compaction.ended.1") => {
            super::message_updater::fold(tx, event, &decoded.0)?;
            super::instruction_state::advance_epoch(tx, event)?;
        }
        Some("session.compaction.ended.2") => {
            super::compaction_job::fold(tx, event, &decoded.0)?;
            super::instruction_state::advance_epoch(tx, event)?;
        }
        Some(
            "session.compaction.admitted.2"
            | "session.compaction.started.2"
            | "session.compaction.failed.2",
        ) => super::compaction_job::fold(tx, event, &decoded.0)?,
        Some(
            "session.compaction.replaced.1"
            | "session.work.completed.1"
            | "session.harness.before.1"
            | "session.harness.after.1"
            | "session.guardrail.approved.1"
            | "session.guardrail.approved.2"
            | "session.permission.approved.1"
            | "session.question.settled.1"
            | "session.review.deferred.1"
            | "session.review.decided.1"
            | "session.review.consumed.1",
        ) => {}
        _ => return super::message_updater::fold(tx, event, &decoded.0),
    }
    Ok(())
}

pub(crate) fn record_error(error: ycoding_schema::DecodeError) -> Error {
    Error::Record(Box::new(error))
}

pub(crate) fn insert_message(
    tx: &mut Write<'_>,
    event: &Event,
    message: &session_message::Info,
) -> Result<(), Error> {
    let JsonValue::Object(value) = message.encode() else {
        return Err(Error::Rejected("message must encode an object"));
    };
    let id = value
        .get(&"id".into())
        .ok_or(Error::Rejected("message ID missing"))?;
    let type_ = value
        .get(&"type".into())
        .ok_or(Error::Rejected("message type missing"))?;
    let mut data = JsonObject::new();
    for (key, value) in value
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), Some("id" | "type")))
    {
        data.insert(key.clone(), value.clone());
    }
    MessageTable::insert(
        tx,
        &Message {
            id: LosslessString::decode(id).map_err(record_error)?,
            session_id: event.aggregate_id.clone(),
            type_: LosslessString::decode(type_).map_err(record_error)?,
            seq: event.seq,
            time_created: event.created,
            time_updated: event.created,
            data: JsonValue::Object(data),
        },
    )
}

pub(crate) fn random_event_id() -> Result<event::Id, Error> {
    use ring::rand::SecureRandom;
    let mut entropy = [0u8; 16];
    ring::rand::SystemRandom::new()
        .fill(&mut entropy)
        .map_err(|_| Error::Rejected("event entropy unavailable"))?;
    event::Id::new(format!(
        "evt_{}",
        entropy
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
    .map_err(record_error)
}
