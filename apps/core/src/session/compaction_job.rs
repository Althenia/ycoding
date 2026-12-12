use super::{context_manifest, key, message_updater, projector, store::Service};
use std::ops::Bound;
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder,
    session, session_compaction, session_event, session_message,
};
use ycoding_store::{
    Error, IndexEntry, IndexOrder, IndexQuery, KeyPart, Write,
    session::{
        ContextState, ContextStateTable, Document, Event, Exclusion, ExclusionTable, Job, JobTable,
        Manifest, ManifestTable, Message, MessageTable, NewEvent, Revision, RevisionTable,
        SessionTable,
    },
    tuple_key,
};

#[derive(Debug)]
pub enum CompactionError {
    Conflict {
        id: Option<LosslessString>,
        message: String,
    },
    Ownership {
        id: LosslessString,
        owner: Option<String>,
        message: String,
    },
    Store(Error),
}

impl std::fmt::Display for CompactionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict { message, .. } | Self::Ownership { message, .. } => {
                write!(formatter, "{message}")
            }
            Self::Store(error) => write!(formatter, "{error}"),
        }
    }
}
impl std::error::Error for CompactionError {}
impl From<Error> for CompactionError {
    fn from(error: Error) -> Self {
        Self::Store(error)
    }
}

type Settled<T> = Result<T, CompactionError>;

pub struct AdmitInput {
    pub id: Option<session_compaction::Id>,
    pub session: session::Id,
    pub trigger: session_compaction::Trigger,
    pub requested_through_message: session_message::Id,
    pub requested_through_seq: i64,
    pub base_context_revision: i64,
    pub target_max_input_tokens: i64,
    pub config_digest: String,
    pub pressure: Option<session_compaction::Pressure>,
}

pub struct Lease {
    pub owner: String,
    pub now: i64,
    pub expires_at: i64,
}

pub enum Target {
    Session(session::Id),
    Job(session_compaction::Id),
}

pub struct EndInput {
    pub id: session_compaction::Id,
    pub owner: String,
    pub manifest: context_manifest::Manifest,
    pub revision: i64,
    pub boundary: session_compaction::Boundary,
    pub metrics: session_compaction::Metrics,
    pub now: i64,
}

pub struct FailInput {
    pub id: session_compaction::Id,
    pub owner: Option<String>,
    pub code: session_compaction::FailureCode,
    pub now: i64,
}

impl Service {
    pub async fn ensure_compaction_revision(
        &self,
        session: &session::Id,
        now: i64,
    ) -> Result<(i64, bool), Error> {
        let session = session.as_lossless().clone();
        self.client
            .submit(move |tx| {
                if let Some(state) = tx.get::<ContextStateTable>(&key(&session))? {
                    if state.status.as_str() != Some("active") {
                        return Err(Error::Rejected("compaction context is quarantined"));
                    }
                    return Ok((state.revision, false));
                }
                let prefix = key(&session);
                let mut upper = prefix.clone();
                while upper.last() == Some(&u8::MAX) {
                    upper.pop();
                }
                *upper
                    .last_mut()
                    .ok_or(Error::Rejected("invalid context prefix"))? += 1;
                let mut cursor = None;
                let mut latest = None;
                loop {
                    let rows = tx.scan::<RevisionTable>(
                        cursor
                            .as_deref()
                            .map_or(Bound::Included(prefix.as_slice()), Bound::Excluded),
                        Bound::Excluded(upper.as_slice()),
                        128,
                    )?;
                    let Some(last) = rows.last() else { break };
                    cursor = Some(tuple_key(&[
                        KeyPart::String(&session),
                        KeyPart::I64(last.revision),
                    ]));
                    latest = Some(last.clone());
                    if rows.len() < 128 {
                        break;
                    }
                }
                let revision = match latest {
                    Some(revision) => revision,
                    None => {
                        let revision = Revision {
                            session_id: session.clone(),
                            revision: 0,
                            parent_revision: None,
                            manifest_digest: None,
                            covered_through_message_id: None,
                            covered_through_seq: None,
                            activation_event_id: None,
                            activation_sequence: None,
                            time_created: now,
                        };
                        RevisionTable::insert(tx, &revision)?;
                        revision
                    }
                };
                if revision.revision > 0
                    && (revision.manifest_digest.is_none()
                        || revision.covered_through_message_id.is_none()
                        || revision.covered_through_seq.is_none()
                        || revision.activation_event_id.is_none())
                {
                    return Err(Error::Rejected("compaction context revision is incomplete"));
                }
                let state = ContextState {
                    session_id: session.clone(),
                    status: "active".into(),
                    revision: revision.revision,
                    manifest_digest: revision.manifest_digest,
                    covered_through_message_id: revision.covered_through_message_id,
                    covered_through_seq: revision.covered_through_seq,
                    time_activated: revision
                        .activation_event_id
                        .as_ref()
                        .map(|_| revision.time_created),
                    activated_event_id: revision.activation_event_id,
                    error_code: None,
                };
                if state.revision > 0 {
                    let digest = state
                        .manifest_digest
                        .as_ref()
                        .ok_or(Error::Rejected("compaction context revision is incomplete"))?;
                    let blob = tx
                        .get::<ManifestTable>(&key(digest))?
                        .ok_or(Error::Rejected("compaction context manifest is missing"))?;
                    let manifest = super::context_manifest::parse_manifest(blob.content.value())
                        .map_err(|_| Error::Rejected("compaction context manifest is invalid"))?;
                    let boundary = text(&manifest.covered_through.message_id);
                    let session_id = session::Id::decode(&JsonValue::String(session.clone()))
                        .map_err(|_| Error::Rejected("invalid session identity"))?;
                    let prepared = super::model_history::prepared_summary_from(
                        &session_id,
                        &state,
                        Some(&blob),
                        |id| tx.get::<MessageTable>(&key(id)),
                    )?
                    .is_some();
                    if revision.parent_revision != Some(manifest.base_context_revision.get())
                        || state.covered_through_message_id.as_ref() != Some(&boundary)
                        || state.covered_through_seq != Some(manifest.covered_through.seq.get())
                        || (!prepared
                            && tx
                                .get::<MessageTable>(&key(&boundary))?
                                .is_none_or(|message| {
                                    message.session_id != session
                                        || message.seq != manifest.covered_through.seq.get()
                                }))
                    {
                        return Err(Error::Rejected(
                            "compaction context manifest does not match the revision",
                        ));
                    }
                    if manifest.summary.is_some()
                        && !prepared
                        && super::model_history::summary_from(
                            &session_id,
                            &state,
                            Some(&blob),
                            |id| tx.get::<MessageTable>(&key(id)),
                        )?
                        .is_none()
                    {
                        return Err(Error::Rejected("compaction context summary is invalid"));
                    }
                }
                ContextStateTable::insert(tx, &state)?;
                Ok((revision.revision, true))
            })?
            .await
    }

    pub async fn compaction_admit(&self, input: AdmitInput, now: i64) -> Settled<Job> {
        self.compaction_admit_attributed(input, now, super::usage_attribution::Attribution::Unset)
            .await
    }

    pub async fn compaction_admit_attributed(
        &self,
        input: AdmitInput,
        now: i64,
        attribution: super::usage_attribution::Attribution,
    ) -> Settled<Job> {
        let usage_anchor = super::usage_attribution::dispatch(
            &self.client,
            input.session.as_lossless(),
            &attribution,
        )
        .await?;
        self.client
            .submit(move |tx| admit(tx, &input, now, usage_anchor))?
            .await?
    }

    pub fn compaction_job(&self, id: &session_compaction::Id) -> Result<Option<Job>, Error> {
        self.client.snapshot()?.get::<JobTable>(&key(&text(id)))
    }

    pub async fn compaction_pending(&self, session: &session::Id) -> Result<Vec<Job>, Error> {
        let session = session.as_lossless().clone();
        self.client.submit(move |tx| active(tx, &session))?.await
    }

    pub async fn compaction_has_unchanged_deterministic_failure(
        &self,
        input: AdmitInput,
    ) -> Result<bool, Error> {
        let client = self.client.clone();
        crate::exec::spawn_blocking(move || {
            let snapshot = client.snapshot()?;
            let failed = jobs_by("failed", |query| {
                snapshot.index_range::<JobTable>("session_compaction_job_recovery_idx", query)
            })?;
            Ok(failed.into_iter().any(|row| {
                row.session_id == *input.session.as_lossless()
                    && row.trigger.as_str() == Some(input.trigger.as_str())
                    && matches!(
                        row.error_code.as_ref().and_then(|code| code.as_str()),
                        Some("context_limit_unresolved" | "invalid_manifest")
                    )
                    && row.requested_through_message_id == text(&input.requested_through_message)
                    && row.requested_through_seq == input.requested_through_seq
                    && row.base_context_revision == input.base_context_revision
                    && row.target_max_input_tokens == Some(input.target_max_input_tokens)
                    && row
                        .config_digest
                        .as_ref()
                        .and_then(|digest| digest.as_str())
                        == Some(input.config_digest.as_str())
            }))
        })
        .await
        .map_err(|_| Error::Domain {
            kind: "compaction.read",
            message: "Compaction failure lookup stopped before completion",
        })?
    }

    pub async fn compaction_claim(&self, target: Target, lease: Lease) -> Settled<Option<Job>> {
        self.client
            .submit(move |tx| claim(tx, &target, &lease))?
            .await?
    }

    pub async fn compaction_heartbeat(
        &self,
        id: session_compaction::Id,
        owner: String,
        expires_at: i64,
    ) -> Settled<Job> {
        self.client
            .submit(move |tx| heartbeat(tx, &id, &owner, expires_at))?
            .await?
    }

    pub async fn compaction_end(&self, input: EndInput) -> Settled<Job> {
        self.client.submit(move |tx| end(tx, &input))?.await?
    }

    pub async fn compaction_fail(&self, input: FailInput) -> Settled<Job> {
        self.client.submit(move |tx| fail(tx, &input))?.await?
    }
}

fn admit(
    tx: &mut Write<'_>,
    input: &AdmitInput,
    now: i64,
    usage_anchor: Option<ycoding_schema::usage_anchor::Ref>,
) -> Result<Settled<Job>, Error> {
    let session = input.session.as_lossless();
    if let Some(id) = &input.id
        && let Some(exact) = tx.get::<JobTable>(&key(&text(id)))?
    {
        return Ok(if matches_admission(&exact, input) {
            Ok(exact)
        } else {
            conflict(
                Some(exact.id),
                "Compaction job ID was reused with different admission input",
            )
        });
    }
    if revert_staged(tx, session)? {
        return Ok(conflict(
            input.id.as_ref().map(text),
            "Compaction cannot activate while a revert is staged",
        ));
    }
    let active = active(tx, session)?;
    if matches!(
        input.trigger,
        session_compaction::Trigger::Consider | session_compaction::Trigger::Advised
    ) && let Some(existing) = active
        .iter()
        .find(|row| row.status.as_str() == Some("running"))
        .or(active.first())
    {
        return Ok(Ok(existing.clone()));
    }
    if let Err(error) = validate(tx, input)? {
        return Ok(Err(error));
    }
    let pending = active
        .iter()
        .filter(|row| row.status.as_str() == Some("pending"))
        .collect::<Vec<_>>();
    if pending.len() > 1 {
        return Ok(conflict(
            input.id.as_ref().map(text),
            "Session has more than one pending compaction job",
        ));
    }
    if let Some(existing) = pending.first() {
        if compatible(existing, input) {
            if input.requested_through_seq <= existing.requested_through_seq {
                return Ok(Ok((*existing).clone()));
            }
            let advanced = Job {
                requested_through_message_id: text(&input.requested_through_message),
                requested_through_seq: input.requested_through_seq,
                ..(*existing).clone()
            };
            JobTable::put(tx, &advanced)?;
            return Ok(Ok(advanced));
        }
        settle_failed(
            tx,
            existing,
            session_compaction::FailureCode::Superseded,
            now,
        )?;
    }
    let id = match &input.id {
        Some(id) => id.clone(),
        None => new_id()?,
    };
    let job = Job {
        id: text(&id),
        session_id: session.clone(),
        legacy_input_id: None,
        trigger: input.trigger.as_str().into(),
        requested_through_message_id: text(&input.requested_through_message),
        requested_through_seq: input.requested_through_seq,
        base_context_revision: input.base_context_revision,
        target_max_input_tokens: Some(input.target_max_input_tokens),
        config_digest: Some(input.config_digest.as_str().into()),
        status: "pending".into(),
        lease_owner: None,
        lease_expires_at: None,
        attempts: 0,
        manifest_digest: None,
        error_code: None,
        error_message: None,
        time_created: now,
        time_started: None,
        time_ended: None,
        usage_anchor: usage_anchor
            .as_ref()
            .map(Document::from_domain)
            .transpose()?,
    };
    JobTable::insert(tx, &job)?;
    publish(
        tx,
        session,
        now,
        "session.compaction.admitted.2",
        ObjectEncoder::new()
            .field("sessionID", &input.session)
            .field("jobID", &id)
            .optional("pressure", &input.pressure)
            .optional("usageAnchor", &usage_anchor)
            .finish(),
    )?;
    Ok(Ok(job))
}

fn validate(tx: &mut Write<'_>, input: &AdmitInput) -> Result<Settled<()>, Error> {
    let invalid = input.base_context_revision < 0
        || input.target_max_input_tokens < 0
        || input.requested_through_seq < 0
        || !digest(&input.config_digest);
    if invalid {
        return Ok(conflict(
            input.id.as_ref().map(text),
            "Compaction admission values are invalid",
        ));
    }
    let state = tx.get::<ContextStateTable>(&key(input.session.as_lossless()))?;
    if state.as_ref().is_none_or(|state| {
        state.status.as_str() != Some("active") || state.revision != input.base_context_revision
    }) {
        return Ok(conflict(
            input.id.as_ref().map(text),
            "Compaction admission does not match the active context revision",
        ));
    }
    let boundary = tx
        .get::<MessageTable>(&key(&text(&input.requested_through_message)))?
        .filter(|row| row.session_id == *input.session.as_lossless());
    if boundary.is_none_or(|row| row.seq != input.requested_through_seq)
        && checkpoint_anchor(
            tx,
            &input.session,
            input.trigger == session_compaction::Trigger::Mandatory,
            &input.requested_through_message,
            input.requested_through_seq,
        )?
        .is_none()
    {
        return Ok(conflict(
            input.id.as_ref().map(text),
            "Compaction admission boundary does not match canonical Session history",
        ));
    }
    Ok(Ok(()))
}

fn revert_staged(tx: &mut Write<'_>, session: &LosslessString) -> Result<bool, Error> {
    Ok(tx
        .get::<SessionTable>(&key(session))?
        .is_some_and(|row| row.revert.is_some()))
}

fn checkpoint_anchor(
    tx: &mut Write<'_>,
    session: &session::Id,
    mandatory: bool,
    message: &session_message::Id,
    sequence: i64,
) -> Result<Option<context_manifest::RollingSummary>, Error> {
    if !mandatory {
        return Ok(None);
    }
    let Some(checkpoint) = super::history_pruning::checkpoint_in(tx, session)? else {
        return Ok(None);
    };
    super::model_history::checkpoint_anchor(&checkpoint, |digest| {
        tx.get::<ManifestTable>(&key(digest))
    })
    .map(|anchor| {
        anchor.filter(|anchor| {
            anchor.covered_through.message_id == *message
                && anchor.covered_through.seq.get() == sequence
        })
    })
}

fn claim(
    tx: &mut Write<'_>,
    target: &Target,
    lease: &Lease,
) -> Result<Settled<Option<Job>>, Error> {
    if lease.owner.is_empty()
        || lease.now < 0
        || lease.expires_at < 0
        || lease.expires_at <= lease.now
    {
        return Ok(conflict(None, "Compaction claim lease values are invalid"));
    }
    let row = match target {
        Target::Job(id) => tx.get::<JobTable>(&key(&text(id)))?,
        Target::Session(session) => next_claimable(tx, session.as_lossless(), lease.now)?,
    };
    let Some(row) = row else {
        return Ok(Ok(None));
    };
    if let Target::Session(session) = target
        && row.session_id != *session.as_lossless()
    {
        return Ok(Ok(None));
    }
    if row.legacy_input_id.is_some() {
        return Ok(conflict(
            Some(row.id),
            "Legacy compaction work is not claimable by this authority",
        ));
    }
    if matches!(row.status.as_str(), Some("pending" | "running"))
        && revert_staged(tx, &row.session_id)?
    {
        return Ok(conflict(
            Some(row.id),
            "Compaction cannot activate while a revert is staged",
        ));
    }
    match row.status.as_str() {
        Some("running") => {
            if row
                .lease_expires_at
                .is_none_or(|expires| expires > lease.now)
            {
                return Ok(Ok(None));
            }
            let reclaimed = Job {
                lease_owner: Some(lease.owner.as_str().into()),
                lease_expires_at: Some(lease.expires_at),
                attempts: row.attempts + 1,
                ..row
            };
            JobTable::put(tx, &reclaimed)?;
            Ok(Ok(Some(reclaimed)))
        }
        Some("pending") => {
            if active(tx, &row.session_id)?
                .iter()
                .any(|other| other.status.as_str() == Some("running"))
            {
                return Ok(Ok(None));
            }
            let started = Job {
                status: "running".into(),
                lease_owner: Some(lease.owner.as_str().into()),
                lease_expires_at: Some(lease.expires_at),
                attempts: row.attempts + 1,
                time_started: Some(lease.now),
                ..row
            };
            JobTable::put(tx, &started)?;
            publish(
                tx,
                &started.session_id,
                lease.now,
                "session.compaction.started.2",
                ObjectEncoder::new()
                    .field("sessionID", &started.session_id)
                    .field("jobID", &started.id)
                    .finish(),
            )?;
            Ok(Ok(Some(started)))
        }
        _ => Ok(Ok(None)),
    }
}

fn heartbeat(
    tx: &mut Write<'_>,
    id: &session_compaction::Id,
    owner: &str,
    expires_at: i64,
) -> Result<Settled<Job>, Error> {
    let identity = Some(text(id));
    if owner.is_empty() || expires_at < 0 {
        return Ok(conflict(identity, "Heartbeat lease values are invalid"));
    }
    let Some(row) = tx.get::<JobTable>(&key(&text(id)))? else {
        return Ok(conflict(identity, "Compaction job does not exist"));
    };
    if row.status.as_str() != Some("running")
        || row.lease_owner.as_ref().and_then(|value| value.as_str()) != Some(owner)
        || row.legacy_input_id.is_some()
    {
        return Ok(ownership(
            text(id),
            Some(owner),
            "Compaction heartbeat is not owned by this lease",
        ));
    }
    let updated = Job {
        lease_expires_at: Some(expires_at),
        ..row
    };
    JobTable::put(tx, &updated)?;
    Ok(Ok(updated))
}

fn end(tx: &mut Write<'_>, input: &EndInput) -> Result<Settled<Job>, Error> {
    let identity = Some(text(&input.id));
    let Some(row) = tx.get::<JobTable>(&key(&text(&input.id)))? else {
        return Ok(conflict(identity, "Compaction job does not exist"));
    };
    if row.legacy_input_id.is_some() {
        return Ok(conflict(
            identity,
            "Legacy compaction work is not settled by this authority",
        ));
    }
    let manifest = &input.manifest;
    let manifest_digest = context_manifest::manifest_digest(manifest);
    if row.status.as_str() == Some("ended") {
        return Ok(
            if row
                .manifest_digest
                .as_ref()
                .and_then(|value| value.as_str())
                == Some(manifest_digest.as_str())
            {
                Ok(row)
            } else {
                conflict(
                    identity,
                    "Ended compaction job was settled with a different manifest",
                )
            },
        );
    }
    if row.status.as_str() != Some("running") {
        return Ok(ownership(
            row.id,
            Some(&input.owner),
            "Compaction job is not running",
        ));
    }
    if row.lease_owner.as_ref().and_then(|value| value.as_str()) != Some(input.owner.as_str()) {
        return Ok(ownership(
            row.id,
            Some(&input.owner),
            "Compaction settlement is not owned by this lease",
        ));
    }
    if input.revision != row.base_context_revision + 1
        || text(&input.boundary.message_id) != row.requested_through_message_id
        || input.boundary.seq.get() != row.requested_through_seq
    {
        return Ok(conflict(
            identity,
            "Compaction settlement does not match its admitted revision and boundary",
        ));
    }
    let metrics = &input.metrics;
    if input.now < 0
        || [
            metrics.excluded_messages.get(),
            metrics.excluded_parts.get(),
            metrics.input_tokens.get(),
            metrics.retained_tokens.get(),
        ]
        .iter()
        .any(|value| *value < 0)
    {
        return Ok(conflict(
            identity,
            "Compaction settlement values are invalid",
        ));
    }
    if manifest.base_context_revision.get() != row.base_context_revision
        || text(&manifest.covered_through.message_id) != row.requested_through_message_id
        || manifest.covered_through.seq.get() != row.requested_through_seq
    {
        return Ok(conflict(
            identity,
            "Compaction manifest does not match its settled revision and boundary",
        ));
    }
    let state = tx.get::<ContextStateTable>(&key(&row.session_id))?;
    if state.as_ref().is_none_or(|state| {
        state.status.as_str() != Some("active") || state.revision != row.base_context_revision
    }) {
        return Ok(conflict(
            identity,
            "Compaction activation does not match the active context revision",
        ));
    }
    if revert_staged(tx, &row.session_id)? {
        return Ok(conflict(
            identity,
            "Compaction cannot activate while a revert is staged",
        ));
    }
    let boundary = tx
        .get::<MessageTable>(&key(&text(&manifest.covered_through.message_id)))?
        .filter(|message| message.session_id == row.session_id);
    let inherited = if boundary.is_none() {
        let session = session::Id::new(row.session_id.clone()).map_err(projector::record_error)?;
        checkpoint_anchor(
            tx,
            &session,
            row.trigger.as_str() == Some("mandatory"),
            &manifest.covered_through.message_id,
            manifest.covered_through.seq.get(),
        )?
    } else {
        None
    };
    if boundary.is_none_or(|message| message.seq != manifest.covered_through.seq.get())
        && !inherited
            .as_ref()
            .zip(manifest.summary.as_ref())
            .is_some_and(|(old, new)| {
                old.covered_through == new.covered_through
                    && old.digest == new.digest
                    && !new.text.is_empty()
                    && manifest.exclusions.is_empty()
                    && manifest.remote.is_none()
                    && manifest.retained_tokens < manifest.input_tokens
            })
    {
        return Ok(conflict(
            identity,
            "Compaction activation boundary does not match canonical Session history",
        ));
    }
    if let Some(summary) = &manifest.summary {
        let summary_seq = summary.covered_through.seq.get();
        let manifest_seq = manifest.covered_through.seq.get();
        if summary_seq > manifest_seq
            || (summary_seq == manifest_seq && summary.covered_through != manifest.covered_through)
        {
            return Ok(conflict(
                identity,
                "Compaction summary does not match canonical history",
            ));
        }
        let summary_boundary = tx
            .get::<MessageTable>(&key(&text(&summary.covered_through.message_id)))?
            .filter(|message| message.session_id == row.session_id);
        if summary_boundary.is_none_or(|message| {
            message.seq != summary_seq
                || crate::instructions::hash(&message.data).encode()
                    != JsonValue::String(summary.digest.clone())
        }) && inherited.is_none()
        {
            return Ok(conflict(
                identity,
                "Compaction summary does not match canonical history",
            ));
        }
    }
    let digest_key = LosslessString::from(manifest_digest.as_str());
    let content = Document::new(manifest.encode())?;
    if let Some(existing) = tx.get::<ManifestTable>(&key(&digest_key))? {
        if context_manifest::payload_digest(existing.content.value()) != manifest_digest {
            return Ok(conflict(
                identity,
                "Compaction manifest content does not match its digest",
            ));
        }
    } else {
        ManifestTable::insert(
            tx,
            &Manifest {
                digest: digest_key.clone(),
                schema_version: 1,
                content,
                input_tokens: manifest.input_tokens,
                retained_tokens: manifest.retained_tokens,
                time_created: input.now,
            },
        )?;
    }
    let ended_event = publish(
        tx,
        &row.session_id,
        input.now,
        "session.compaction.ended.2",
        ObjectEncoder::new()
            .field("sessionID", &row.session_id)
            .field("jobID", &row.id)
            .field("revision", &(input.revision as f64))
            .field("boundary", &input.boundary)
            .field("metrics", &input.metrics)
            .finish(),
    )?;
    activate(
        tx,
        &row,
        manifest,
        &manifest_digest,
        &ended_event,
        input.now,
    )?;
    super::skill::mark_cue(
        tx,
        &row.session_id,
        "session.compacted",
        &ended_event.id,
        input.now,
    )?;
    let ended = Job {
        status: "ended".into(),
        lease_owner: None,
        lease_expires_at: None,
        manifest_digest: Some(digest_key),
        time_ended: Some(input.now),
        ..row
    };
    JobTable::put(tx, &ended)?;
    let session = session::Id::new(ended.session_id.clone()).map_err(projector::record_error)?;
    super::transcript::checkpoint(tx, &session)?;
    Ok(Ok(ended))
}

fn fail(tx: &mut Write<'_>, input: &FailInput) -> Result<Settled<Job>, Error> {
    let identity = Some(text(&input.id));
    let Some(row) = tx.get::<JobTable>(&key(&text(&input.id)))? else {
        return Ok(conflict(identity, "Compaction job does not exist"));
    };
    if row.legacy_input_id.is_some() {
        return Ok(conflict(
            identity,
            "Legacy compaction work is not settled by this authority",
        ));
    }
    if row.status.as_str() == Some("failed") {
        return Ok(
            if row.error_code.as_ref().and_then(|value| value.as_str()) == Some(input.code.as_str())
            {
                Ok(row)
            } else {
                conflict(
                    identity,
                    "Failed compaction job was settled with a different code",
                )
            },
        );
    }
    if row.status.as_str() == Some("ended") {
        return Ok(conflict(identity, "Ended compaction job cannot fail"));
    }
    if input.now < 0 {
        return Ok(conflict(identity, "Compaction failure time is invalid"));
    }
    let pending = row.status.as_str() == Some("pending");
    if pending
        && !matches!(
            input.code,
            session_compaction::FailureCode::Cancelled
                | session_compaction::FailureCode::Superseded
        )
    {
        return Ok(conflict(
            identity,
            "Pending compaction work can only be cancelled or superseded",
        ));
    }
    if pending && input.owner.is_some() {
        return Ok(ownership(
            row.id,
            input.owner.as_deref(),
            "Pending compaction work has no lease owner",
        ));
    }
    if !pending
        && row.lease_owner.as_ref().and_then(|value| value.as_str()) != input.owner.as_deref()
    {
        return Ok(ownership(
            row.id,
            input.owner.as_deref(),
            "Compaction failure is not owned by this lease",
        ));
    }
    Ok(Ok(settle_failed(tx, &row, input.code, input.now)?))
}

fn settle_failed(
    tx: &mut Write<'_>,
    row: &Job,
    code: session_compaction::FailureCode,
    now: i64,
) -> Result<Job, Error> {
    let message = failure_message(code);
    let failed = Job {
        status: "failed".into(),
        lease_owner: None,
        lease_expires_at: None,
        error_code: Some(code.as_str().into()),
        error_message: Some(message.into()),
        time_ended: Some(now),
        ..row.clone()
    };
    JobTable::put(tx, &failed)?;
    publish(
        tx,
        &failed.session_id,
        now,
        "session.compaction.failed.2",
        ObjectEncoder::new()
            .field("sessionID", &failed.session_id)
            .field("jobID", &failed.id)
            .field("code", &code)
            .field(
                "error",
                &ycoding_schema::session_error::Error {
                    r#type: format!("compaction_{}", code.as_str()).as_str().into(),
                    message: message.into(),
                },
            )
            .finish(),
    )?;
    Ok(failed)
}

fn failure_message(code: session_compaction::FailureCode) -> &'static str {
    match code {
        session_compaction::FailureCode::Cancelled => "Compaction was cancelled",
        session_compaction::FailureCode::Superseded => {
            "Compaction was superseded by a newer request"
        }
        session_compaction::FailureCode::InvalidManifest => {
            "Compaction produced an invalid manifest"
        }
        session_compaction::FailureCode::ProtectedStateChanged => {
            "Protected Session state changed during compaction"
        }
        session_compaction::FailureCode::ContextLimitUnresolved => {
            "Compaction did not resolve the context limit"
        }
        session_compaction::FailureCode::MigrationFailed => "Compaction migration failed",
        session_compaction::FailureCode::ProviderFailed => "Compaction provider request failed",
    }
}

fn publish(
    tx: &mut Write<'_>,
    session: &LosslessString,
    now: i64,
    kind: &str,
    data: JsonValue,
) -> Result<Event, Error> {
    projector::append(
        tx,
        &NewEvent {
            id: projector::random_event_id()?.as_lossless().clone(),
            aggregate_id: session.clone(),
            created: now,
            type_: kind.into(),
            data,
        },
    )
}

fn activate(
    tx: &mut Write<'_>,
    row: &Job,
    manifest: &super::context_manifest::Manifest,
    manifest_digest: &str,
    event: &Event,
    now: i64,
) -> Result<(), Error> {
    let revision = row.base_context_revision + 1;
    RevisionTable::insert(
        tx,
        &Revision {
            session_id: row.session_id.clone(),
            revision,
            parent_revision: Some(row.base_context_revision),
            manifest_digest: Some(manifest_digest.into()),
            covered_through_message_id: Some(text(&manifest.covered_through.message_id)),
            covered_through_seq: Some(manifest.covered_through.seq.get()),
            activation_event_id: Some(event.id.clone()),
            activation_sequence: Some(event.seq),
            time_created: now,
        },
    )?;
    let prefix = key(&row.session_id);
    let mut after = None;
    loop {
        let page = tx.index_range::<ExclusionTable>(
            "session_context_exclusion_current_target_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if page.is_empty() {
            break;
        }
        after = page.last().map(|entry| entry.cursor.clone());
        for entry in page {
            let record = entry.record;
            tx.delete::<ExclusionTable>(&tuple_key(&[
                KeyPart::String(&record.session_id),
                KeyPart::I64(record.context_revision),
                KeyPart::String(&record.target_key),
            ]))?;
        }
    }
    for exclusion in &manifest.exclusions {
        ExclusionTable::insert(
            tx,
            &Exclusion {
                session_id: row.session_id.clone(),
                context_revision: revision,
                target_key: exclusion.target_key().into(),
                target_kind: exclusion.target_kind().into(),
                target_selector: Document::new(exclusion.target())?,
                dependency_group: exclusion.dependency_group().map(LosslessString::from),
                reason: exclusion.reason().into(),
                manifest_digest: manifest_digest.into(),
            },
        )?;
    }
    ContextStateTable::put(
        tx,
        &ContextState {
            session_id: row.session_id.clone(),
            status: "active".into(),
            revision,
            manifest_digest: Some(manifest_digest.into()),
            covered_through_message_id: Some(text(&manifest.covered_through.message_id)),
            covered_through_seq: Some(manifest.covered_through.seq.get()),
            activated_event_id: Some(event.id.clone()),
            time_activated: Some(now),
            error_code: None,
        },
    )?;
    ycoding_store::resources::rebase_state(
        tx,
        &row.session_id,
        manifest
            .summary
            .as_ref()
            .map_or(manifest.covered_through.seq.get(), |summary| {
                summary.covered_through.seq.get()
            }),
    )
}

fn jobs(tx: &mut Write<'_>, status: &str) -> Result<Vec<Job>, Error> {
    jobs_by(status, |query| {
        tx.index_range::<JobTable>("session_compaction_job_recovery_idx", query)
    })
}

fn jobs_by(
    status: &str,
    mut range: impl FnMut(IndexQuery<'_>) -> Result<Vec<IndexEntry<Job>>, Error>,
) -> Result<Vec<Job>, Error> {
    let prefix = tuple_key(&[KeyPart::String(&status.into())]);
    let mut rows = Vec::new();
    let mut after = None;
    loop {
        let page = range(IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: Some(&prefix),
            order: IndexOrder::Ascending,
            after: after.as_ref(),
            limit: 128,
        })?;
        let Some(last) = page.last() else {
            return Ok(rows);
        };
        after = Some(last.cursor.clone());
        rows.extend(page.into_iter().map(|entry| entry.record));
    }
}

fn active(tx: &mut Write<'_>, session: &LosslessString) -> Result<Vec<Job>, Error> {
    let mut rows = jobs(tx, "pending")?;
    rows.extend(jobs(tx, "running")?);
    rows.retain(|row| row.session_id == *session && row.legacy_input_id.is_none());
    rows.sort_by(|left, right| {
        left.time_created.cmp(&right.time_created).then_with(|| {
            left.id
                .to_utf8()
                .unwrap_or_default()
                .cmp(&right.id.to_utf8().unwrap_or_default())
        })
    });
    Ok(rows)
}

fn next_claimable(
    tx: &mut Write<'_>,
    session: &LosslessString,
    now: i64,
) -> Result<Option<Job>, Error> {
    let rows = active(tx, session)?;
    if let Some(running) = rows
        .iter()
        .find(|row| row.status.as_str() == Some("running"))
    {
        return Ok(running
            .lease_expires_at
            .is_some_and(|expires| expires <= now)
            .then(|| running.clone()));
    }
    Ok(rows
        .into_iter()
        .find(|row| row.status.as_str() == Some("pending")))
}

fn matches_admission(row: &Job, input: &AdmitInput) -> bool {
    row.session_id == *input.session.as_lossless()
        && row.trigger.as_str() == Some(input.trigger.as_str())
        && row.requested_through_message_id == text(&input.requested_through_message)
        && row.requested_through_seq == input.requested_through_seq
        && row.base_context_revision == input.base_context_revision
        && row.target_max_input_tokens == Some(input.target_max_input_tokens)
        && row.config_digest.as_ref().and_then(|value| value.as_str())
            == Some(input.config_digest.as_str())
}

fn compatible(row: &Job, input: &AdmitInput) -> bool {
    row.session_id == *input.session.as_lossless()
        && row.base_context_revision == input.base_context_revision
        && row.target_max_input_tokens == Some(input.target_max_input_tokens)
        && row.config_digest.as_ref().and_then(|value| value.as_str())
            == Some(input.config_digest.as_str())
}

fn conflict<T>(id: Option<LosslessString>, message: &str) -> Settled<T> {
    Err(CompactionError::Conflict {
        id,
        message: message.into(),
    })
}

fn ownership<T>(id: LosslessString, owner: Option<&str>, message: &str) -> Settled<T> {
    Err(CompactionError::Ownership {
        id,
        owner: owner.map(str::to_string),
        message: message.into(),
    })
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn text<T: DomainEncode>(value: &T) -> LosslessString {
    match value.encode() {
        JsonValue::String(text) => text,
        _ => unreachable!("identifier encodes a string"),
    }
}

fn new_id() -> Result<session_compaction::Id, Error> {
    let entropy = projector::random_event_id()?;
    session_compaction::Id::decode(&JsonValue::String(
        format!(
            "cmp_{}",
            entropy
                .as_lossless()
                .to_utf8()
                .unwrap_or_default()
                .trim_start_matches("evt_")
        )
        .as_str()
        .into(),
    ))
    .map_err(projector::record_error)
}

pub(crate) fn fold(
    tx: &mut Write<'_>,
    event: &Event,
    decoded: &session_event::Event,
) -> Result<(), Error> {
    let data = decoded.data.encode();
    let path = JsonPath::default();
    let object = ObjectDecoder::new(&data, &path).map_err(projector::record_error)?;
    let job_id: LosslessString = object.field("jobID").map_err(projector::record_error)?;
    let Some(job) = tx.get::<JobTable>(&key(&job_id))? else {
        return Ok(());
    };
    let current = current(tx, &event.aggregate_id, &job_id)?;
    let (base, pressure) = match &current {
        Some((_, _, base, pressure)) => (base.clone(), pressure.clone()),
        None => (
            session_message::CompactionBase {
                id: session_message::Id::from_event(&decoded.id),
                metadata: None,
                time: session_message::BaseTime {
                    created: ycoding_schema::schema::DateTimeUtcFromMillis::new(
                        job.time_created as f64,
                    )
                    .map_err(projector::record_error)?,
                },
            },
            None,
        ),
    };
    let job_id = session_compaction::Id::decode(&JsonValue::String(job.id.clone()))
        .map_err(projector::record_error)?;
    let trigger = session_compaction::Trigger::decode(&JsonValue::String(job.trigger.clone()))
        .map_err(projector::record_error)?;
    let pressure = pressure.or(object
        .optional("pressure")
        .map_err(projector::record_error)?);
    let compaction = match event.type_.as_str() {
        Some("session.compaction.admitted.2") => {
            session_message::Compaction::Pending(session_message::CompactionPending {
                base,
                job_id,
                trigger,
                pressure,
                summary: None,
                recent: None,
            })
        }
        Some("session.compaction.started.2") => {
            session_message::Compaction::Running(session_message::CompactionRunning {
                base,
                job_id,
                trigger,
                pressure,
                summary: None,
                recent: None,
            })
        }
        Some("session.compaction.ended.2") => {
            session_message::Compaction::Completed(session_message::CompactionCompleted {
                base,
                job_id,
                trigger,
                pressure,
                revision: object.field("revision").map_err(projector::record_error)?,
                boundary: object.field("boundary").map_err(projector::record_error)?,
                metrics: object.field("metrics").map_err(projector::record_error)?,
                summary: None,
                recent: None,
            })
        }
        _ => session_message::Compaction::Failed(session_message::CompactionFailed {
            base,
            job_id,
            trigger,
            pressure,
            code: object.field("code").map_err(projector::record_error)?,
            error: object.field("error").map_err(projector::record_error)?,
            summary: None,
            recent: None,
        }),
    };
    let message = session_message::Info::Compaction(compaction);
    match current {
        Some((row, ..)) => message_updater::update_message(tx, &row, &message),
        None => projector::insert_message(tx, event, &message),
    }
}

type Current = (
    Message,
    session_compaction::Id,
    session_message::CompactionBase,
    Option<session_compaction::Pressure>,
);

fn current(
    tx: &mut Write<'_>,
    session: &LosslessString,
    job_id: &LosslessString,
) -> Result<Option<Current>, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(session),
        KeyPart::String(&"compaction".into()),
    ]);
    let mut after = None;
    loop {
        let rows = tx.index_range::<MessageTable>(
            "session_message_session_type_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        if rows.is_empty() {
            return Ok(None);
        }
        after = rows.last().map(|row| row.cursor.clone());
        for entry in rows {
            let row = entry.record;
            let session_message::Info::Compaction(compaction) = row.info()? else {
                continue;
            };
            let (found, base, pressure) = match compaction {
                session_message::Compaction::Pending(value) => {
                    (value.job_id, value.base, value.pressure)
                }
                session_message::Compaction::Running(value) => {
                    (value.job_id, value.base, value.pressure)
                }
                session_message::Compaction::Completed(value) => {
                    (value.job_id, value.base, value.pressure)
                }
                session_message::Compaction::Failed(value) => {
                    (value.job_id, value.base, value.pressure)
                }
                _ => continue,
            };
            if text(&found) == *job_id {
                return Ok(Some((row, found, base, pressure)));
            }
        }
    }
}
