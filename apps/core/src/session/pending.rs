use super::retired_input;
use super::{index::PendingKind, key, store::Service};
use std::ops::Bound;
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder,
    event, session, session_event, session_message, session_pending, usage_anchor,
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Write,
    session::{
        self as tables, Admission, AdmissionReceipt, AdmissionReceiptTable, ContextStateTable,
        EventTable, MessageTable, NewEvent, Pending, PendingTable, SessionTable,
    },
    tuple_key,
};

#[derive(Clone, Debug)]
pub struct Request {
    pub id: session_message::Id,
    pub session_id: session::Id,
    pub input: session_pending::Message,
    pub event_id: event::Id,
    pub created: i64,
}

#[derive(Clone, Debug)]
pub struct Admitted {
    pub pending: Pending,
    pub wake: bool,
    pub fresh: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Promotion {
    Promoted,
    Reconciled,
    Changed,
    Rejected,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Remove,
    Steer,
}

pub(crate) fn conflict() -> Error {
    Error::Domain {
        kind: "input_identity",
        message: "input identity belongs to another session or kind, or has no admitted event",
    }
}

pub fn edit_revision(row: &Pending) -> Option<u64> {
    if row.type_.as_str() != Some("user") || row.delivery.as_ref()?.as_str() != Some("queue") {
        return None;
    }
    let JsonValue::Object(data) = &row.data else {
        return None;
    };
    let JsonValue::Object(metadata) = data.get(&"metadata".into())? else {
        return None;
    };
    if input_origin(Some(metadata)) != Some("direct")
        || [
            "nativeSource",
            "appServerTurnID",
            "sharedContext",
            "coordination",
            "expandedCommand",
        ]
        .iter()
        .any(|key| metadata.get(&(*key).into()).is_some())
    {
        return None;
    }
    match data.get(&"editRevision".into()) {
        None => Some(0),
        Some(value) => ycoding_schema::schema::PositiveInt::decode(value)
            .ok()
            .map(|revision| revision.get() as u64),
    }
}

fn pending_for_control(
    tx: &mut Write<'_>,
    session: &LosslessString,
    input: &LosslessString,
) -> Result<Pending, Error> {
    tx.get::<PendingTable>(&key(input))?
        .filter(|row| &row.session_id == session)
        .ok_or(Error::Domain {
            kind: "pending_input_not_found",
            message: "Pending input not found",
        })
}

impl Service {
    pub fn admission(
        &self,
        session: &session::Id,
        id: &session_message::Id,
        kind: &str,
    ) -> Result<Option<AdmissionReceipt>, Error> {
        let snapshot = self.client.snapshot()?;
        let Some(receipt) = snapshot.get::<AdmissionReceiptTable>(&key(id.as_lossless()))? else {
            return Ok(None);
        };
        if receipt.session_id != *session.as_lossless() || receipt.type_.as_str() != Some(kind) {
            return Err(conflict());
        }
        if super::revert::committed_after(&snapshot, session, receipt.admitted_seq)? {
            return Ok(None);
        }
        Ok(Some(receipt))
    }

    pub async fn edit_pending(
        &self,
        id: &session::Id,
        input_id: &session_message::Id,
        expected_revision: u64,
        text: LosslessString,
        now: i64,
    ) -> Result<u64, Error> {
        let _inbox = super::autonomy::inbox(&self.client, id).await;
        let id = id.as_lossless().clone();
        let input_id = input_id.as_lossless().clone();
        self.client
            .submit(move |tx| {
                let row = pending_for_control(tx, &id, &input_id)?;
                let revision = edit_revision(&row).ok_or(Error::Domain {
                    kind: "pending_edit_invalid",
                    message: "Only your queued prompts can be edited.",
                })?;
                if revision != expected_revision {
                    return Err(Error::Domain {
                        kind: "pending_edit_stale",
                        message: "The queued prompt changed. Review the latest text before saving.",
                    });
                }
                if text.as_str().is_none_or(|text| text.trim().is_empty()) {
                    return Err(Error::Domain {
                        kind: "pending_edit_invalid",
                        message: "Enter nonempty prompt text.",
                    });
                }
                let next = ycoding_schema::schema::PositiveInt::new(revision as i64 + 1).map_err(
                    |_| Error::Domain {
                        kind: "pending_edit_invalid",
                        message: "The queued prompt has reached its edit limit.",
                    },
                )?;
                super::projector::append(
                    tx,
                    &NewEvent {
                        id: super::projector::random_event_id()?.as_lossless().clone(),
                        aggregate_id: id.clone(),
                        created: now,
                        type_: "session.input.edited.1".into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", &id)
                            .field("inputID", &input_id)
                            .field("text", &text)
                            .field("editRevision", &next)
                            .finish(),
                    },
                )?;
                Ok(next.get() as u64)
            })?
            .await
    }

    pub async fn control_pending(
        &self,
        id: &session::Id,
        input_id: &session_message::Id,
        control: Control,
        now: i64,
    ) -> Result<bool, Error> {
        let _inbox = super::autonomy::inbox(&self.client, id).await;
        let id = id.as_lossless().clone();
        let input_id = input_id.as_lossless().clone();
        self.client
            .submit(move |tx| {
                let pending = pending_for_control(tx, &id, &input_id)?;
                if pending.type_.as_str() != Some("user") {
                    return Err(Error::Domain {
                        kind: "pending_input_invalid",
                        message: "Only pending user inputs can be removed or steered",
                    });
                }
                if control == Control::Steer
                    && pending
                        .delivery
                        .as_ref()
                        .and_then(|delivery| delivery.as_str())
                        == Some("steer")
                {
                    return Ok(false);
                }
                super::projector::append(tx, &control_event(&pending, control, now)?)?;
                Ok(true)
            })?
            .await
    }

    fn pending_kind(&self, id: &session::Id) -> Result<Option<PendingKind>, Error> {
        match self.index_snapshot() {
            Ok(snapshot) => return Ok(snapshot.status.pending_kind(id.as_lossless())),
            Err(error) if super::index::is_recovering(&error) => {}
            Err(error) => return Err(error),
        }
        tables::collection::pending_kind(&self.client.snapshot()?, id.as_lossless())
    }

    pub(crate) fn has_pending(&self, id: &session::Id) -> Result<bool, Error> {
        Ok(self.pending_kind(id)?.is_some())
    }

    pub fn has_eligible_pending(&self, id: &session::Id) -> Result<bool, Error> {
        Ok(self.pending_kind(id)? == Some(PendingKind::Deliverable))
    }

    pub fn has_pending_compaction(&self, id: &session::Id) -> Result<bool, Error> {
        Ok(self.pending_kind(id)? == Some(PendingKind::Compaction))
    }

    pub fn pending_list(&self, id: &session::Id) -> Result<Vec<Pending>, Error> {
        self.pipeline.pending_now(&self.client, id)
    }

    pub async fn pending_list_staged_async(&self, id: &session::Id) -> Result<Vec<Pending>, Error> {
        self.pending_list_shared(id)
            .await
            .map(std::sync::Arc::unwrap_or_clone)
    }

    pub async fn pending_list_shared(
        &self,
        id: &session::Id,
    ) -> Result<std::sync::Arc<Vec<Pending>>, Error> {
        self.pipeline.pending(id).await
    }

    pub(super) fn pending_list_in(
        snapshot: &ycoding_store::Snapshot,
        id: &session::Id,
    ) -> Result<Vec<Pending>, Error> {
        let mut rows = Self::pending_rows(snapshot, id)?;
        rows.retain(|row| row.type_.as_str() != Some("compaction"));
        Ok(rows)
    }

    pub(crate) fn pending_rows(
        snapshot: &ycoding_store::Snapshot,
        id: &session::Id,
    ) -> Result<Vec<Pending>, Error> {
        tables::collection::pending(snapshot, id.as_lossless())
    }

    pub async fn promote_steers(&self, id: &session::Id, now: i64) -> Result<usize, Error> {
        let steers = self
            .pipeline
            .pending(id)
            .await?
            .iter()
            .filter(|pending| {
                pending
                    .delivery
                    .as_ref()
                    .and_then(|delivery| delivery.as_str())
                    == Some("steer")
            })
            .map(|pending| pending.id.clone())
            .collect::<Vec<_>>();
        let mut promoted = 0;
        for pending in steers {
            match self.promote_input(id, &pending, now).await? {
                Promotion::Promoted => promoted += 1,
                Promotion::Reconciled | Promotion::Rejected => {}
                Promotion::Changed | Promotion::Missing => break,
            }
        }
        Ok(promoted)
    }

    pub async fn promote_next_queued(&self, id: &session::Id, now: i64) -> Result<bool, Error> {
        let Some(pending) = self
            .pipeline
            .pending(id)
            .await?
            .iter()
            .find(|pending| {
                pending
                    .delivery
                    .as_ref()
                    .and_then(|delivery| delivery.as_str())
                    == Some("queue")
            })
            .map(|pending| pending.id.clone())
        else {
            return Ok(false);
        };
        Ok(matches!(
            self.promote_input(id, &pending, now).await?,
            Promotion::Promoted | Promotion::Reconciled
        ))
    }

    pub async fn promote_input(
        &self,
        id: &session::Id,
        input_id: &ycoding_schema::LosslessString,
        now: i64,
    ) -> Result<Promotion, Error> {
        self.promote_input_with_cues(id, input_id, now, Vec::new(), Vec::new(), None)
            .await
    }

    pub(crate) async fn promote_input_with_cues(
        &self,
        id: &session::Id,
        input_id: &ycoding_schema::LosslessString,
        now: i64,
        cues: Vec<super::skill::LifecycleCue>,
        explicit: Vec<ycoding_schema::skill::Id>,
        prepared: Option<(i64, Option<u64>)>,
    ) -> Result<Promotion, Error> {
        let _inbox = super::autonomy::inbox(&self.client, id).await;
        let id = id.as_lossless().clone();
        let input_id = input_id.clone();
        self.client
            .submit(move |tx| {
                let prefix = key(&id);
                let mut after = None;
                loop {
                    let rows = tx.index_range_each::<PendingTable>(
                        "session_pending_session_admitted_seq_idx",
                        IndexQuery {
                            lower: Bound::Unbounded,
                            upper: Bound::Unbounded,
                            prefix: Some(&prefix),
                            order: IndexOrder::Ascending,
                            after: after.as_ref(),
                            limit: 128,
                        },
                    )?;
                    if rows.iter().any(|(_, row)| {
                        row.as_ref()
                            .is_ok_and(|row| row.type_.as_str() == Some("compaction"))
                    }) {
                        return Ok(Promotion::Missing);
                    }
                    let Some((last, _)) = rows.last() else {
                        break;
                    };
                    after = Some(last.clone());
                }
                let Some(pending) = tx.get::<PendingTable>(&key(&input_id))? else {
                    return Ok(match tx.get::<MessageTable>(&key(&input_id))? {
                        Some(message) if message.session_id == id => Promotion::Reconciled,
                        _ => Promotion::Missing,
                    });
                };
                if pending.session_id != id || pending.type_.as_str() == Some("compaction") {
                    return Ok(Promotion::Missing);
                }
                if prepared.is_some_and(|snapshot| {
                    snapshot != (pending.admitted_seq, edit_revision(&pending))
                }) {
                    return Ok(Promotion::Changed);
                }
                if retired_input::reject(tx, &pending, now)? {
                    return Ok(Promotion::Rejected);
                }
                super::projector::append(
                    tx,
                    &NewEvent {
                        id: super::projector::random_event_id()?.as_lossless().clone(),
                        aggregate_id: id.clone(),
                        created: now,
                        type_: "session.input.promoted.1".into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", &id)
                            .field("inputID", &pending.id)
                            .finish(),
                    },
                )?;
                super::skill::assign_cues(tx, &cues, &pending.id, &explicit, now)?;
                Ok(Promotion::Promoted)
            })?
            .await
    }

    pub async fn reject_retired_pending(
        &self,
        session_id: &session::Id,
        input_id: &ycoding_schema::LosslessString,
        now: i64,
    ) -> Result<bool, Error> {
        let _inbox = super::autonomy::inbox(&self.client, session_id).await;
        let session_id = session_id.as_lossless().clone();
        let input_id = input_id.clone();
        self.client
            .submit(move |tx| {
                let Some(pending) = tx.get::<PendingTable>(&key(&input_id))? else {
                    return Ok(false);
                };
                if pending.session_id != session_id {
                    return Ok(false);
                }
                retired_input::reject(tx, &pending, now)
            })?
            .await
    }

    pub fn pending(&self, id: &session_message::Id) -> Result<Option<Pending>, Error> {
        self.client
            .snapshot()?
            .get::<PendingTable>(&key(id.as_lossless()))?
            .map(validate)
            .transpose()
    }

    pub async fn admit_input(&self, request: Request) -> Result<Admitted, Error> {
        self.admit_input_attributed(request, None).await
    }

    pub async fn admit_with_paths(
        &self,
        request: Request,
        paths: Vec<super::attachment_admission::VerifiedPath>,
    ) -> Result<Admitted, Error> {
        super::autonomy::Service::new(self.client.clone())
            .admit_checked(
                self,
                request,
                None,
                super::autonomy::Origin::User,
                None,
                (!paths.is_empty()).then_some(super::runner::InputCue {
                    command: None,
                    paths,
                }),
            )
            .await
            .map_err(|error| match error {
                super::autonomy::Error::Store(error) => error,
                super::autonomy::Error::NotFound(_) => Error::Domain {
                    kind: "not_found",
                    message: "Session not found",
                },
            })
    }

    pub async fn admit_input_attributed(
        &self,
        request: Request,
        caused_by: Option<usage_anchor::Ref>,
    ) -> Result<Admitted, Error> {
        self.admit_input_checked(request, caused_by, None).await
    }

    pub(crate) async fn admit_input_checked(
        &self,
        request: Request,
        caused_by: Option<usage_anchor::Ref>,
        admission: Option<CheckedAdmission>,
    ) -> Result<Admitted, Error> {
        let session = self.get(&request.session_id)?.ok_or(Error::Domain {
            kind: "not_found",
            message: "Session not found",
        })?;
        let user = matches!(request.input, session_pending::Message::User(_));
        if session.revert.is_some()
            && user
            && !matches!(
                &admission,
                Some(CheckedAdmission::AppTurn { .. } | CheckedAdmission::Meeting(_))
            )
            && !self.has_existing_admission(&request.session_id, &request.id, "user")?
        {
            super::revert::commit(self, &session, request.created).await?;
        }
        let id = request.session_id.clone();
        let (pending, fresh) = self.admit_record(request, caused_by, admission).await?;
        let wake = (user && fresh)
            || self
                .get(&id)?
                .is_some_and(|session| session.revert.is_none());
        Ok(Admitted {
            pending,
            wake,
            fresh,
        })
    }

    fn has_existing_admission(
        &self,
        session: &session::Id,
        id: &session_message::Id,
        kind: &str,
    ) -> Result<bool, Error> {
        let snapshot = self.client.snapshot()?;
        if snapshot
            .get::<PendingTable>(&key(id.as_lossless()))?
            .is_some()
            || snapshot
                .get::<MessageTable>(&key(id.as_lossless()))?
                .is_some()
        {
            return Ok(true);
        }
        let Some(receipt) = snapshot.get::<AdmissionReceiptTable>(&key(id.as_lossless()))? else {
            return Ok(false);
        };
        if receipt.session_id != *session.as_lossless() || receipt.type_.as_str() != Some(kind) {
            return Ok(true);
        }
        Ok(!super::revert::committed_after(
            &snapshot,
            session,
            receipt.admitted_seq,
        )?)
    }

    pub async fn admit(&self, request: Request) -> Result<Pending, Error> {
        self.admit_attributed(request, None).await
    }

    pub async fn admit_attributed(
        &self,
        request: Request,
        caused_by: Option<usage_anchor::Ref>,
    ) -> Result<Pending, Error> {
        self.admit_record(request, caused_by, None)
            .await
            .map(|(pending, _)| pending)
    }

    async fn admit_record(
        &self,
        request: Request,
        caused_by: Option<usage_anchor::Ref>,
        admission: Option<CheckedAdmission>,
    ) -> Result<(Pending, bool), Error> {
        self.client
            .submit(move |tx| match admission {
                Some(CheckedAdmission::Meeting(location)) => {
                    let row = tx.get::<SessionTable>(&key(request.session_id.as_lossless()))?;
                    if !row.is_some_and(|row| {
                        row.directory == *location.directory.as_lossless()
                            && row.workspace_id.as_ref()
                                == location.workspace_id.as_ref().map(|id| id.as_lossless())
                            && row.scope.as_str() == Some("bound")
                            && row.parent_id.is_none()
                            && row.time_archived.is_none()
                            && row.revert.is_none()
                    }) {
                        return Err(tx.reject(Error::Rejected(
                            "Meeting engineering Session placement changed",
                        )));
                    }
                    admit_in(tx, &request, &caused_by)
                }
                Some(CheckedAdmission::GoalDecision(check)) => {
                    if !check(tx)? {
                        return Err(Error::Rejected("goal decision authority changed"));
                    }
                    admit_in(tx, &request, &caused_by)
                }
                Some(CheckedAdmission::Native(native)) => {
                    native.gate.with(tx, Some(&request.session_id), |tx| {
                        admit_in(tx, &request, &caused_by)
                    })
                }
                Some(CheckedAdmission::Coordination(admission)) => {
                    admit_coordination_in(tx, request, &caused_by, &admission)
                }
                Some(CheckedAdmission::AppTurn {
                    turn,
                    directory,
                    start,
                }) => admit_app_turn_in(tx, &request, &caused_by, &turn, &directory, start),
                None => admit_in(tx, &request, &caused_by),
            })?
            .await
    }
}

pub(crate) fn admit_in(
    tx: &mut Write<'_>,
    request: &Request,
    caused_by: &Option<usage_anchor::Ref>,
) -> Result<(Pending, bool), Error> {
    let record = pending_record(request)?;
    if tx.get::<PendingTable>(&key(&record.id))?.is_some()
        || tx.get::<MessageTable>(&key(&record.id))?.is_some()
    {
        return match tables::admit(tx, &record)? {
            Admission::Pending(existing) => validate(existing),
            Admission::Promoted(_) => promoted(tx, &record)?.ok_or_else(|| tx.reject(conflict())),
        }
        .map(|pending| (pending, false));
    }
    if let Some(original) = promoted_from_history(tx, &record)? {
        return Ok((original, false));
    }
    if tx.get::<AdmissionReceiptTable>(&key(&record.id))?.is_some() {
        tx.delete::<AdmissionReceiptTable>(&key(&record.id))?;
    }
    let event = tables::append(
        tx,
        &NewEvent {
            id: request.event_id.as_lossless().clone(),
            aggregate_id: record.session_id.clone(),
            created: request.created,
            type_: event::versioned_type(&"session.input.admitted".into(), 1.0),
            data: ObjectEncoder::new()
                .field("sessionID", &request.session_id)
                .field("inputID", &request.id)
                .field("input", &request.input)
                .optional("causedBy", caused_by)
                .finish(),
        },
        None,
    )?;
    let tables::Append::Appended(event) = event else {
        return Err(tx.reject(conflict()));
    };
    let record = Pending {
        admitted_seq: event.seq,
        ..record
    };
    PendingTable::insert(tx, &record)?;
    AdmissionReceiptTable::insert(tx, &receipt(&record, caused_by.clone())?)?;
    Ok((record, true))
}

pub(crate) fn receipt(
    record: &Pending,
    caused_by: Option<usage_anchor::Ref>,
) -> Result<AdmissionReceipt, Error> {
    let (text, metadata) = match record.type_.as_str() {
        Some("user") => {
            let input = session_pending::UserData::decode(&record.data)
                .map_err(super::projector::record_error)?;
            (input.text, input.metadata)
        }
        Some("synthetic") => {
            let input = session_pending::SyntheticData::decode(&record.data)
                .map_err(super::projector::record_error)?;
            (input.text, input.metadata)
        }
        _ => return Err(conflict()),
    };
    let field = |name: &str, limit: usize| match metadata
        .as_ref()
        .and_then(|value| value.get(&name.into()))
    {
        Some(JsonValue::String(value)) if value.code_units().count() <= limit => {
            Some(value.clone())
        }
        _ => None,
    };
    let input_origin = field("inputOrigin", 16).filter(|origin| {
        matches!(
            origin.as_str(),
            Some("direct" | "subagent" | "plugin" | "review" | "runtime" | "coordination")
        )
    });
    let coordination_group_id = match metadata
        .as_ref()
        .and_then(|value| value.get(&"coordination".into()))
    {
        Some(JsonValue::Object(value)) => match value.get(&"groupID".into()) {
            Some(JsonValue::String(group))
                if ycoding_schema::coordination::GroupId::new(group.clone()).is_ok() =>
            {
                Some(group.clone())
            }
            _ => None,
        },
        _ => None,
    };
    let notice_source =
        field("source", 32).filter(|source| source.as_str() == Some("project_notification"));
    let notice_group_id = notice_source
        .as_ref()
        .and_then(|_| field("groupID", 96))
        .filter(|group| ycoding_schema::coordination::GroupId::new(group.clone()).is_ok());
    let notice_member_session_id = notice_source
        .as_ref()
        .and_then(|_| field("memberSessionID", 128))
        .filter(|member| session::Id::new(member.clone()).is_ok());
    let notice_member_sequence = match metadata
        .as_ref()
        .and_then(|value| value.get(&"memberSequence".into()))
    {
        Some(JsonValue::Number(value))
            if *value >= 0.0 && *value < 9_223_372_036_854_775_808.0 && value.fract() == 0.0 =>
        {
            Some(*value as i64)
        }
        _ => None,
    };
    let notice_member_sequence = notice_source.as_ref().and(notice_member_sequence);
    let goal_decision = metadata
        .as_ref()
        .and_then(|metadata| metadata.get(&"goalDecision".into()))
        .and_then(|value| {
            let JsonValue::Object(value) = value else {
                return None;
            };
            let JsonValue::Object(requirement) = value.get(&"requirement".into())? else {
                return None;
            };
            let JsonValue::Object(candidate) = value.get(&"candidate".into())? else {
                return None;
            };
            let string = |object: &ycoding_schema::JsonObject, name: &str, max: usize| match object
                .get(&name.into())
            {
                Some(JsonValue::String(text)) if text.code_units().count() <= max => {
                    Some(text.clone())
                }
                _ => None,
            };
            let outcome = string(value, "outcome", 16)?;
            if !matches!(outcome.as_str(), Some("waiting" | "settled" | "resumed")) {
                return None;
            }
            let digest = string(requirement, "goalDigest", 64)?;
            if !digest.as_str().is_some_and(|digest| {
                digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            }) {
                return None;
            }
            let kind = string(candidate, "kind", 16)?;
            if !matches!(
                kind.as_str(),
                Some("permission" | "guardrail" | "form" | "question" | "child_question")
            ) {
                return None;
            }
            let session_id = string(candidate, "sessionID", 128)?;
            session::Id::new(session_id.clone()).ok()?;
            let request_id = string(candidate, "requestID", 256)?;
            let fingerprint = string(candidate, "fingerprint", 128)?;
            let mut selected = ycoding_schema::JsonObject::new();
            selected.insert("outcome".into(), JsonValue::String(outcome));
            let mut requirement = ycoding_schema::JsonObject::new();
            requirement.insert("goalDigest".into(), JsonValue::String(digest));
            selected.insert("requirement".into(), JsonValue::Object(requirement));
            let mut candidate_selected = ycoding_schema::JsonObject::new();
            candidate_selected.insert("kind".into(), JsonValue::String(kind));
            candidate_selected.insert("sessionID".into(), JsonValue::String(session_id));
            candidate_selected.insert("requestID".into(), JsonValue::String(request_id));
            candidate_selected.insert("fingerprint".into(), JsonValue::String(fingerprint));
            if string(candidate, "action", 128)
                .as_ref()
                .and_then(LosslessString::as_str)
                == Some(crate::tools::policy::questions::spending::ACTION)
            {
                candidate_selected.insert(
                    "action".into(),
                    JsonValue::String(crate::tools::policy::questions::spending::ACTION.into()),
                );
            }
            selected.insert("candidate".into(), JsonValue::Object(candidate_selected));
            if let Some(JsonValue::Object(source)) = value.get(&"source".into())
                && let (Some(message), Some(call)) = (
                    string(source, "messageID", 128)
                        .filter(|id| session_message::Id::new(id.clone()).is_ok()),
                    string(source, "callID", 128),
                )
            {
                let mut source_selected = ycoding_schema::JsonObject::new();
                source_selected.insert("messageID".into(), JsonValue::String(message));
                source_selected.insert("callID".into(), JsonValue::String(call));
                selected.insert("source".into(), JsonValue::Object(source_selected));
            }
            Some(JsonValue::Object(selected))
        });
    Ok(AdmissionReceipt {
        id: record.id.clone(),
        session_id: record.session_id.clone(),
        type_: record.type_.clone(),
        delivery: record.delivery.clone(),
        admitted_seq: record.admitted_seq,
        time_created: record.time_created,
        text_digest: Some(
            super::prompt_cache::sha256(&super::prompt_cache::canonical_json(&JsonValue::String(
                text,
            )))
            .into(),
        ),
        input_origin,
        coordination_group_id,
        notice_source,
        notice_group_id,
        notice_member_session_id,
        notice_member_sequence,
        caused_by: caused_by
            .as_ref()
            .map(ycoding_store::session::Document::from_domain)
            .transpose()?,
        goal_decision,
    })
}

pub(crate) enum CheckedAdmission {
    Meeting(ycoding_schema::location::Ref),
    GoalDecision(super::orchestration::Atomic),
    Native(Box<crate::dots::Admission>),
    Coordination(Box<crate::coordination::Admission>),
    AppTurn {
        turn: session_message::Id,
        directory: ycoding_schema::LosslessString,
        start: bool,
    },
}

fn admit_app_turn_in(
    tx: &mut Write<'_>,
    request: &Request,
    caused_by: &Option<usage_anchor::Ref>,
    turn: &session_message::Id,
    directory: &ycoding_schema::LosslessString,
    start: bool,
) -> Result<(Pending, bool), Error> {
    let reject = || Error::Domain {
        kind: "app_turn_conflict",
        message: "Turn input no longer owns the Session inbox",
    };
    let prefix = key(request.session_id.as_lossless());
    let Some(row) = tx.get::<SessionTable>(&prefix)? else {
        return Err(tx.reject(reject()));
    };
    if row.directory != *directory
        || row.workspace_id.is_some()
        || row.parent_id.is_some()
        || row.scope.as_str() != Some("bound")
        || row.time_archived.is_some()
        || row.revert.is_some()
    {
        return Err(tx.reject(reject()));
    }
    if start
        && !tx
            .index_range::<PendingTable>(
                "session_pending_session_admitted_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 1,
                },
            )?
            .is_empty()
    {
        return Err(tx.reject(reject()));
    }
    let (pending, fresh) = admit_in(tx, request, caused_by)?;
    if !fresh && (start || request.id == *turn || !belongs_to_app_turn(&pending, turn)?) {
        return Err(tx.reject(reject()));
    }
    Ok((pending, fresh))
}

pub(crate) fn withdraw_app_turn_in(
    tx: &mut Write<'_>,
    id: &ycoding_schema::LosslessString,
    turn: &session_message::Id,
    now: i64,
) -> Result<(), Error> {
    let prefix = key(id);
    let mut after = None;
    loop {
        let rows = tx.index_range::<PendingTable>(
            "session_pending_session_admitted_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if rows.is_empty() {
            return Ok(());
        }
        after = rows.last().map(|row| row.cursor.clone());
        for row in rows {
            if belongs_to_app_turn(&row.record, turn)? {
                super::projector::append(tx, &control_event(&row.record, Control::Remove, now)?)?;
            }
        }
    }
}

fn belongs_to_app_turn(pending: &Pending, turn: &session_message::Id) -> Result<bool, Error> {
    if pending.type_.as_str() != Some("user") {
        return Ok(false);
    }
    let user =
        session_pending::UserData::decode(&pending.data).map_err(super::projector::record_error)?;
    Ok(user
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get(&"appServerTurnID".into()))
        == Some(&turn.encode()))
}

fn control_event(pending: &Pending, control: Control, now: i64) -> Result<NewEvent, Error> {
    Ok(NewEvent {
        id: super::projector::random_event_id()?.as_lossless().clone(),
        aggregate_id: pending.session_id.clone(),
        created: now,
        type_: match control {
            Control::Remove => "session.input.withdrawn.1",
            Control::Steer => "session.input.steered.1",
        }
        .into(),
        data: ObjectEncoder::new()
            .field("sessionID", &pending.session_id)
            .field("inputID", &pending.id)
            .finish(),
    })
}

pub(crate) fn validate_coordination_in(
    tx: &mut Write<'_>,
    request: &Request,
    admission: &crate::coordination::Admission,
) -> Result<(), Error> {
    crate::coordination::authority::authorize_member_in(
        tx,
        &admission.sender_session_id,
        &request.session_id,
        &admission.group_id,
    )?;
    let group =
        tx.get::<ycoding_store::coordination::GroupTable>(&key(admission.group_id.as_lossless()))?;
    if request.id != admission.message_id
        || !group.is_some_and(|group| {
            group.master_session_id == *admission.master_session_id.as_lossless()
        })
    {
        return Err(tx.reject(coordination_refused()));
    }
    Ok(())
}

pub(crate) fn input_origin(metadata: Option<&ycoding_schema::JsonObject>) -> Option<&str> {
    match metadata?.get(&"inputOrigin".into())? {
        ycoding_schema::JsonValue::String(origin) => origin.as_str(),
        _ => None,
    }
}

fn coordination_refused() -> Error {
    Error::Domain {
        kind: "CoordinationRuntime.RefusedError",
        message: "Project admission is no longer authorized",
    }
}

fn admit_coordination_in(
    tx: &mut Write<'_>,
    mut request: Request,
    caused_by: &Option<usage_anchor::Ref>,
    admission: &crate::coordination::Admission,
) -> Result<(Pending, bool), Error> {
    validate_coordination_in(tx, &request, admission)?;
    let probe = pending_record(&request)?;
    let prior = match tx.get::<PendingTable>(&key(&probe.id))? {
        Some(prior) => Some(validate(prior)?),
        None if tx.get::<MessageTable>(&key(&probe.id))?.is_some() => promoted(tx, &probe)?,
        None => promoted_from_history(tx, &probe)?,
    };
    if let Some(prior) = prior {
        let old = session_pending::UserData::decode(&prior.data)
            .map_err(super::projector::record_error)?;
        let session_pending::Message::User(user) = &request.input else {
            return Err(tx.reject(coordination_refused()));
        };
        let metadata = old.metadata.as_ref();
        let provenance = metadata.and_then(|metadata| metadata.get(&"coordination".into()));
        let group = provenance.and_then(|value| {
            if let ycoding_schema::JsonValue::Object(fields) = value {
                fields.get(&"groupID".into())
            } else {
                None
            }
        });
        if prior.session_id != *request.session_id.as_lossless()
            || old.text != user.data.text
            || input_origin(metadata) != Some("coordination")
            || group != Some(&admission.group_id.encode())
        {
            return Err(tx.reject(coordination_refused()));
        }
        return Ok((prior, false));
    }
    let session_pending::Message::User(user) = &mut request.input else {
        return Err(tx.reject(coordination_refused()));
    };
    let mut metadata = ycoding_schema::JsonObject::new();
    for (key, value) in user
        .data
        .metadata
        .as_ref()
        .into_iter()
        .flat_map(|metadata| metadata.iter())
    {
        if !matches!(
            key.as_str(),
            Some(
                "sharedContext"
                    | "nativeSource"
                    | "inputOrigin"
                    | "coordination"
                    | "appServerTurnID"
            )
        ) {
            metadata.insert(key.clone(), value.clone());
        }
    }
    metadata.insert("inputOrigin".into(), "coordination".encode());
    metadata.insert(
        "coordination".into(),
        ObjectEncoder::new()
            .field("groupID", &admission.group_id)
            .field("masterSessionID", &admission.master_session_id)
            .field("senderSessionID", &admission.sender_session_id)
            .field("messageID", &admission.message_id)
            .optional("model", &admission.model)
            .finish(),
    );
    user.data.metadata = Some(metadata);
    admit_in(tx, &request, caused_by)
}

fn pending_record(request: &Request) -> Result<Pending, Error> {
    let (type_, data, delivery) = match &request.input {
        session_pending::Message::User(input) => {
            ("user", input.data.encode(), input.delivery.encode())
        }
        session_pending::Message::Synthetic(input) => {
            ("synthetic", input.data.encode(), input.delivery.encode())
        }
    };
    let ycoding_schema::JsonValue::String(delivery) = delivery else {
        return Err(conflict());
    };
    Ok(Pending {
        id: request.id.as_lossless().clone(),
        session_id: request.session_id.as_lossless().clone(),
        type_: type_.into(),
        data,
        delivery: Some(delivery),
        admitted_seq: 0,
        time_created: request.created,
    })
}

fn validate(row: Pending) -> Result<Pending, Error> {
    row.info()?;
    Ok(row)
}

fn promoted_from_history(tx: &mut Write<'_>, record: &Pending) -> Result<Option<Pending>, Error> {
    if let Some(receipt) = tx.get::<AdmissionReceiptTable>(&key(&record.id))? {
        if receipt.session_id != record.session_id || receipt.type_ != record.type_ {
            return Err(tx.reject(conflict()));
        }
        let session = session::Id::new(record.session_id.clone())
            .map_err(|error| Error::Record(Box::new(error)))?;
        if !super::revert::committed_after_in(tx, &session, receipt.admitted_seq)? {
            if let Some(original) = promoted(tx, record)? {
                return Ok(Some(original));
            }
            return Err(tx.reject(Error::Domain {
                kind: "history_pruned",
                message: "Covered input content was discarded; read its admission receipt",
            }));
        }
        return Ok(None);
    }
    if !tx
        .get::<ContextStateTable>(&key(&record.session_id))?
        .is_some_and(|state| state.covered_through_seq.is_some())
        && input_event_seq(tx, record, "session.input.deleted.1")?.is_none()
    {
        return Ok(None);
    }
    let Some(seq) = input_event_seq(tx, record, "session.input.promoted.1")? else {
        return Ok(None);
    };
    let session = session::Id::new(record.session_id.clone())
        .map_err(|error| Error::Record(Box::new(error)))?;
    if super::revert::committed_after_in(tx, &session, seq)? {
        return Ok(None);
    }
    promoted(tx, record)
}

fn input_event_seq(tx: &mut Write<'_>, record: &Pending, kind: &str) -> Result<Option<i64>, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(&record.session_id),
        KeyPart::String(&kind.into()),
    ]);
    let mut after = None;
    loop {
        let events = tx.index_range::<EventTable>(
            "event_aggregate_type_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if let Some(event) = events.iter().find(|event| {
            matches!(&event.record.data, ycoding_schema::JsonValue::Object(data)
                if data.get(&"inputID".into()) == Some(&ycoding_schema::JsonValue::String(record.id.clone())))
        }) {
            return Ok(Some(event.record.seq));
        }
        let Some(last) = events.last() else {
            return Ok(None);
        };
        after = Some(last.cursor.clone());
    }
}

fn promoted(tx: &mut Write<'_>, record: &Pending) -> Result<Option<Pending>, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(&record.session_id),
        KeyPart::String(&event::versioned_type(
            &"session.input.admitted".into(),
            1.0,
        )),
    ]);
    let mut after = None;
    loop {
        let events = tx.index_range::<EventTable>(
            "event_aggregate_type_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        for event in &events {
            let Ok(admitted) = session_event::InputAdmitted::decode(&event.record.data) else {
                continue;
            };
            let value = admitted.encode();
            let path = JsonPath::default();
            let object = ObjectDecoder::new(&value, &path)
                .map_err(|error| Error::Record(Box::new(error)))?;
            let id: session_message::Id = object
                .field("inputID")
                .map_err(|error| Error::Record(Box::new(error)))?;
            if id.as_lossless() != &record.id {
                continue;
            }
            let input: session_pending::Message = object
                .field("input")
                .map_err(|error| Error::Record(Box::new(error)))?;
            let (type_, data, delivery) = match input {
                session_pending::Message::User(input) => {
                    ("user", input.data.encode(), input.delivery.encode())
                }
                session_pending::Message::Synthetic(input) => {
                    ("synthetic", input.data.encode(), input.delivery.encode())
                }
            };
            if record.type_.as_str() != Some(type_) {
                return Err(tx.reject(conflict()));
            }
            let ycoding_schema::JsonValue::String(delivery) = delivery else {
                return Err(tx.reject(conflict()));
            };
            return Ok(Some(Pending {
                admitted_seq: event.record.seq,
                time_created: event.record.created,
                data,
                delivery: Some(delivery),
                ..record.clone()
            }));
        }
        if events.is_empty() {
            return Ok(None);
        }
        after = events.last().map(|event| event.cursor.clone());
    }
}

#[cfg(test)]
#[path = "pending/coordination_tests.rs"]
mod coordination_tests;
