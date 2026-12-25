use super::{context_manifest, key, message_updater, projector, store::Service};
use std::{
    ops::{Bound, ControlFlow},
    sync::Arc,
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder,
    session, session_compaction, session_event, session_message,
};
use ycoding_store::{
    Error, IndexCursor, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    session::{
        ContextState, ContextStateTable, Document, Event, Exclusion, ExclusionTable, Job, JobTable,
        Manifest, ManifestTable, Message, MessageTable, NewEvent, Revision, RevisionTable,
        SessionTable, clear_running, diagnostics::HistoryTable, point_running, remove_source,
        running_job, source_holds, source_key,
    },
    tuple_key,
};

const RECENT_JOBS: usize = 32;
const RECOVERY_PAGE: usize = 64;
const JOINED_REQUESTS: f64 = 64.0;
const PROTECTION_PAGE: usize = 64;
const PROTECTION: &str = "Compaction history protection";

pub const PROTECTED_STATE_CHANGED: &str = "Protected Session state changed before publication";

/// Checks inside the publishing transaction that what the summary was finished with still holds.
pub type Fence =
    Arc<dyn Fn(&mut Write<'_>, &context_manifest::Manifest) -> Result<bool, Error> + Send + Sync>;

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

#[derive(Clone)]
pub struct EndInput {
    pub id: session_compaction::Id,
    pub owner: String,
    pub manifest: context_manifest::Manifest,
    pub revision: i64,
    pub boundary: session_compaction::Boundary,
    pub metrics: session_compaction::Metrics,
    pub basis: Option<LosslessString>,
    pub fence: Option<Fence>,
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
                let latest = super::history_pruning::latest_revision(tx, &session)?;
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
                let prepared = [
                    revision.manifest_digest.is_some(),
                    revision.covered_through_message_id.is_some(),
                    revision.covered_through_seq.is_some(),
                    revision.activation_event_id.is_some(),
                ];
                if prepared.contains(&true) && prepared.contains(&false) {
                    return Err(Error::Rejected("compaction context revision is incomplete"));
                }
                let parent = revision.parent_revision;
                let state = super::history_pruning::revision_state(revision);
                if let Some(digest) = &state.manifest_digest {
                    let blob = tx
                        .get::<ManifestTable>(&key(digest))?
                        .ok_or(Error::Rejected("compaction context manifest is missing"))?;
                    if !super::model_history::authentic(&blob, digest) {
                        return Err(Error::Rejected(
                            "compaction context manifest does not match its digest",
                        ));
                    }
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
                    if parent.unwrap_or(0) != manifest.base_context_revision.get()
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
                Ok((state.revision, true))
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
        self.fork_ready(&input.session, super::fork::Need::Context)
            .await?;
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

    pub async fn compaction_requested(
        &self,
        session: &session::Id,
        id: &session_compaction::Id,
    ) -> Settled<Option<Job>> {
        let (session, id) = (session.as_lossless().clone(), id.clone());
        self.client
            .submit(move |tx| requested(tx, &session, &id))?
            .await?
    }

    pub async fn compaction_request(
        &self,
        input: AdmitInput,
        renew: bool,
        now: i64,
    ) -> Settled<Job> {
        self.fork_ready(&input.session, super::fork::Need::Context)
            .await?;
        let usage_anchor = super::usage_attribution::dispatch(
            &self.client,
            input.session.as_lossless(),
            &super::usage_attribution::Attribution::Unset,
        )
        .await?;
        self.client
            .submit(move |tx| request(tx, input, renew, now, usage_anchor))?
            .await?
    }

    pub fn compaction_job(&self, id: &session_compaction::Id) -> Result<Option<Job>, Error> {
        self.client.snapshot()?.get::<JobTable>(&key(&text(id)))
    }

    pub async fn compaction_pending(&self, session: &session::Id) -> Result<Vec<Job>, Error> {
        let session = session.as_lossless().clone();
        self.client.submit(move |tx| active(tx, &session))?.await
    }

    pub async fn compaction_failures(
        &self,
        session: &session::Id,
        revision: i64,
    ) -> Result<Vec<Job>, Error> {
        let client = self.client.clone();
        let session = session.clone();
        crate::exec::spawn_blocking(move || {
            let snapshot = client.snapshot()?;
            let prefix = key(session.as_lossless());
            let mut end = prefix.clone();
            end.push(u8::MAX);
            let mut failures = Vec::new();
            for row in snapshot.scan_ordered::<HistoryTable>(
                Bound::Included(&prefix),
                Bound::Excluded(&end),
                IndexOrder::Descending,
                RECENT_JOBS,
            )? {
                let entry = session_compaction::HistoryJob::decode(&row.entry)
                    .map_err(projector::record_error)?;
                if entry.status != session_compaction::HistoryStatus::Failed {
                    continue;
                }
                failures.extend(
                    snapshot
                        .get::<JobTable>(&key(&text(&entry.job_id)))?
                        .filter(|job| job.base_context_revision == revision),
                );
            }
            Ok(failures)
        })
        .await
        .map_err(|_| Error::Domain {
            kind: "compaction.read",
            message: "Compaction failure lookup stopped before completion",
        })?
    }

    pub async fn compaction_has_unchanged_deterministic_failure(
        &self,
        input: AdmitInput,
    ) -> Result<bool, Error> {
        Ok(self
            .compaction_failures(&input.session, input.base_context_revision)
            .await?
            .iter()
            .any(|job| {
                (job.trigger.as_str() == Some("manual"))
                    == (input.trigger == session_compaction::Trigger::Manual)
                    && matches!(
                        job.error_code.as_ref().and_then(|code| code.as_str()),
                        Some("context_limit_unresolved" | "invalid_manifest")
                    )
                    && job.requested_through_message_id == text(&input.requested_through_message)
                    && job.requested_through_seq == input.requested_through_seq
                    && job.target_max_input_tokens == Some(input.target_max_input_tokens)
                    && job
                        .config_digest
                        .as_ref()
                        .and_then(|digest| digest.as_str())
                        == Some(input.config_digest.as_str())
            }))
    }

    /// Runs at every start, because version 0.4.6 may have compacted this store in between.
    pub async fn protect_covered_history(&self, now: i64) -> Result<usize, Error> {
        super::transcript::release_all(&self.client, now).await?;
        let mut protected = 0;
        let mut after = None;
        loop {
            let client = self.client.clone();
            let from = after.take();
            let (found, next) =
                crate::exec::spawn_blocking(move || exposed(&client.snapshot()?, from.as_deref()))
                    .await
                    .map_err(|_| Error::Rejected("compaction history scan failed"))??;
            match self.protect(found.clone(), now).await {
                Ok(count) => protected += count,
                Err(error) if error.stops_start() => return Err(error),
                Err(_) => {
                    for job in found {
                        let name = job.0.to_utf8().unwrap_or_default();
                        protected += crate::skip::usable(
                            self.protect(vec![job], now).await,
                            PROTECTION,
                            &name,
                            crate::skip::UNSAVED,
                        )?
                        .unwrap_or(0);
                    }
                }
            }
            if next.is_none() {
                return Ok(protected);
            }
            after = next;
        }
    }

    async fn protect(&self, jobs: Vec<Exposed>, now: i64) -> Result<usize, Error> {
        if jobs.is_empty() {
            return Ok(0);
        }
        self.client
            .submit(move |tx| {
                let mut protected = 0;
                let mut sessions = std::collections::BTreeSet::new();
                for (id, digest) in &jobs {
                    let Some(job) = tx.get::<JobTable>(&key(id))? else {
                        continue;
                    };
                    if sessions.insert(job.session_id.clone()) {
                        protected += protect_active(tx, &job.session_id, now)?;
                    }
                    protected += usize::from(replace_digest(tx, id, digest, now)?);
                }
                Ok(protected)
            })?
            .await
    }

    pub async fn cancel_interrupted_compactions(&self, now: i64) -> Result<usize, Error> {
        let mut cancelled = 0;
        for status in ["pending", "running"] {
            let mut after = None;
            loop {
                let client = self.client.clone();
                let from = after.clone();
                let page = crate::exec::spawn_blocking(move || {
                    unfinished(&client.snapshot()?, status, from.as_ref())
                })
                .await
                .map_err(|_| Error::Rejected("interrupted compaction scan failed"))?;
                let (interrupted, next) = match page {
                    Err(error) if !error.stops_start() => {
                        tracing::warn!(%error, "interrupted compactions could not be read");
                        break;
                    }
                    page => page?,
                };
                for id in interrupted {
                    cancelled += usize::from(self.cancel_interrupted(id, now).await?);
                }
                if next.is_none() {
                    break;
                }
                after = next;
            }
        }
        Ok(cancelled)
    }

    async fn cancel_interrupted(&self, id: LosslessString, now: i64) -> Result<bool, Error> {
        let settled = self
            .client
            .submit(move |tx| {
                let Some(row) = tx.get::<JobTable>(&key(&id))?.filter(is_unfinished) else {
                    return Ok(false);
                };
                settle_failed(tx, &row, session_compaction::FailureCode::Cancelled, now)?;
                Ok(true)
            })?
            .await;
        match settled {
            Err(error) if !error.stops_start() => {
                tracing::warn!(%error, "an interrupted compaction could not be settled");
                Ok(false)
            }
            settled => settled,
        }
    }

    pub(super) async fn compaction_helper(
        &self,
        job: &Job,
        created: NewEvent,
        binding: Option<session_event::ProfileBinding>,
    ) -> Result<bool, Error> {
        let job = job.clone();
        self.client
            .submit(move |tx| {
                if !leased(tx, &job)? {
                    return Ok(false);
                }
                let id = key(&created.aggregate_id);
                if tx.get::<SessionTable>(&id)?.is_none() {
                    projector::append(tx, &created)?;
                }
                let bound = tx
                    .get::<SessionTable>(&id)?
                    .and_then(|row| row.profile_binding)
                    .map(|bound| bound.domain())
                    .transpose()?;
                if let Some(binding) = binding
                    && bound.as_ref() != Some(&binding)
                {
                    projector::bind_profile(tx, &created, &binding)?;
                }
                Ok(true)
            })?
            .await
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
    if input.trigger == session_compaction::Trigger::Automatic
        && let Some(existing) = active
            .iter()
            .find(|row| row.status.as_str() == Some("running"))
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
        if input.trigger == session_compaction::Trigger::Automatic
            && existing.trigger.as_str() == Some("manual")
        {
            let refreshed = Job {
                requested_through_message_id: text(&input.requested_through_message),
                requested_through_seq: input.requested_through_seq,
                base_context_revision: input.base_context_revision,
                target_max_input_tokens: Some(input.target_max_input_tokens),
                config_digest: Some(input.config_digest.as_str().into()),
                ..(*existing).clone()
            };
            JobTable::put(tx, &refreshed)?;
            return Ok(Ok(refreshed));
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

pub(super) fn request_prefix(session: &LosslessString) -> LosslessString {
    format!(
        "compaction-request:{}:",
        ycoding_schema::stringify_json(&JsonValue::String(session.clone()))
    )
    .into()
}

fn request_key(session: &LosslessString, id: &session_compaction::Id) -> LosslessString {
    format!(
        "{}{}",
        request_prefix(session).to_utf8().unwrap_or_default(),
        ycoding_schema::stringify_json(&id.encode())
    )
    .into()
}

fn successor_key(session: &LosslessString, job: &LosslessString) -> LosslessString {
    request_note(session, "successor", job)
}

fn joined_key(session: &LosslessString, job: &LosslessString) -> LosslessString {
    request_note(session, "joined", job)
}

fn request_note(session: &LosslessString, note: &str, job: &LosslessString) -> LosslessString {
    format!(
        "{}{note}:{}",
        request_prefix(session).to_utf8().unwrap_or_default(),
        ycoding_schema::stringify_json(&JsonValue::String(job.clone()))
    )
    .into()
}

fn linked(
    tx: &mut Write<'_>,
    session: &LosslessString,
    name: &LosslessString,
) -> Result<Option<Job>, Error> {
    let Some(link) = tx.get::<ycoding_store::resources::KvTable>(&key(name))? else {
        return Ok(None);
    };
    let JsonValue::String(job) = link.value.value() else {
        return Ok(None);
    };
    Ok(tx
        .get::<JobTable>(&key(job))?
        .filter(|job| job.session_id == *session))
}

/// The job that carries on the work of `job` when that one was superseded.
fn successor(tx: &mut Write<'_>, mut job: Job) -> Result<Job, Error> {
    while superseded(&job) {
        let name = successor_key(&job.session_id, &job.id);
        let Some(next) = linked(tx, &job.session_id, &name)? else {
            break;
        };
        job = next;
    }
    Ok(job)
}

pub(super) fn superseded(job: &Job) -> bool {
    job.status.as_str() == Some("failed")
        && job.error_code.as_ref().and_then(|code| code.as_str()) == Some("superseded")
}

fn requested(
    tx: &mut Write<'_>,
    session: &LosslessString,
    id: &session_compaction::Id,
) -> Result<Settled<Option<Job>>, Error> {
    if let Some(joined) = linked(tx, session, &request_key(session, id))? {
        return successor(tx, joined).map(|job| Ok(Some(job)));
    }
    let Some(own) = tx.get::<JobTable>(&key(&text(id)))? else {
        return Ok(Ok(None));
    };
    if own.session_id != *session || own.trigger.as_str() != Some("manual") {
        return Ok(conflict(
            Some(own.id),
            "Compaction job ID belongs to another request",
        ));
    }
    successor(tx, own).map(|job| Ok(Some(job)))
}

fn request(
    tx: &mut Write<'_>,
    mut input: AdmitInput,
    renew: bool,
    now: i64,
    usage_anchor: Option<ycoding_schema::usage_anchor::Ref>,
) -> Result<Settled<Job>, Error> {
    let session = input.session.as_lossless().clone();
    let asked = input.id.clone();
    let mut replaced = None;
    if let Some(id) = &asked {
        match requested(tx, &session, id)? {
            Ok(Some(job)) if renew && superseded(&job) => {
                input.id = None;
                replaced = Some(job.id);
            }
            Ok(Some(job)) => return Ok(Ok(job)),
            Ok(None) => {}
            Err(error) => return Ok(Err(error)),
        }
    }
    if revert_staged(tx, &session)? {
        return Ok(conflict(
            asked.as_ref().map(text),
            "Compaction cannot activate while a revert is staged",
        ));
    }
    let running = active(tx, &session)?
        .into_iter()
        .find(|row| row.status.as_str() == Some("running"));
    let job = match running {
        Some(running) => running,
        None => match admit(tx, &input, now, usage_anchor)? {
            Ok(job) => job,
            Err(error) => return Ok(Err(error)),
        },
    };
    let link = Document::new(JsonValue::String(job.id.clone()))?;
    if let Some(replaced) = replaced {
        ycoding_store::resources::set_kv(tx, &successor_key(&session, &replaced), &link, now)?;
    } else if let Some(id) = &asked
        && job.id != text(id)
    {
        let name = joined_key(&session, &job.id);
        let count = tx
            .get::<ycoding_store::resources::KvTable>(&key(&name))?
            .map_or(0.0, |row| match row.value.value() {
                JsonValue::Number(count) => *count,
                _ => 0.0,
            });
        if count >= JOINED_REQUESTS {
            return Ok(conflict(
                Some(text(id)),
                "Too many requests already wait for this compaction",
            ));
        }
        let count = Document::new(JsonValue::Number(count + 1.0))?;
        ycoding_store::resources::set_kv(tx, &name, &count, now)?;
        ycoding_store::resources::set_kv(tx, &request_key(&session, id), &link, now)?;
    }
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
            input.trigger == session_compaction::Trigger::Automatic,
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
    automatic: bool,
    message: &session_message::Id,
    sequence: i64,
) -> Result<Option<context_manifest::RollingSummary>, Error> {
    if !automatic {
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
            point_running(tx, &reclaimed, lease.now)?;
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
            point_running(tx, &started, lease.now)?;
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

/// What an ended job records instead of the summary itself: version 0.4.6 removes the original
/// messages of a Session once an ended job names its active summary.
fn receipt(job: &LosslessString, manifest: &LosslessString) -> JsonValue {
    ObjectEncoder::new()
        .field(
            "receipt",
            &ObjectEncoder::new()
                .field("jobID", job)
                .field("manifestDigest", manifest)
                .finish(),
        )
        .finish()
}

fn write_receipt(
    tx: &mut Write<'_>,
    job: &LosslessString,
    manifest: &LosslessString,
    now: i64,
) -> Result<LosslessString, Error> {
    let content = receipt(job, manifest);
    let digest = LosslessString::from(context_manifest::payload_digest(&content));
    ycoding_store::session::hold_manifest(tx, &digest)?;
    if tx.get::<ManifestTable>(&key(&digest))?.is_none() {
        ManifestTable::insert(
            tx,
            &Manifest {
                digest: digest.clone(),
                schema_version: 1,
                content: Document::new(content)?,
                input_tokens: 0,
                retained_tokens: 0,
                time_created: now,
            },
        )?;
    }
    Ok(digest)
}

/// Lets one ended job name its receipt instead of the summary.
fn replace_digest(
    tx: &mut Write<'_>,
    id: &LosslessString,
    digest: &LosslessString,
    now: i64,
) -> Result<bool, Error> {
    let Some(job) = tx.get::<JobTable>(&key(id))?.filter(|job| {
        job.status.as_str() == Some("ended") && job.manifest_digest.as_ref() == Some(digest)
    }) else {
        return Ok(false);
    };
    let receipt = write_receipt(tx, id, digest, now)?;
    JobTable::put(
        tx,
        &Job {
            manifest_digest: Some(receipt),
            ..job
        },
    )?;
    Ok(true)
}

/// Version 0.4.6 removes the originals below the active summary of a Session as soon as one ended job
/// names it. All those jobs change together, so no stop in between leaves one behind.
pub(super) fn protect_active(
    tx: &mut Write<'_>,
    owner: &LosslessString,
    now: i64,
) -> Result<usize, Error> {
    let Some(digest) = tx
        .get_each::<ContextStateTable>(&key(owner))?
        .and_then(Result::ok)
        .filter(|state| state.status.as_str() == Some("active"))
        .and_then(|state| state.manifest_digest)
    else {
        return Ok(0);
    };
    let Some(covered) = tx
        .get_each::<ManifestTable>(&key(&digest))?
        .and_then(Result::ok)
        .and_then(|row| context_manifest::parse_manifest(row.content.value()).ok())
        .and_then(|manifest| manifest.summary)
        .map(|summary| summary.covered_through)
    else {
        return Ok(0);
    };
    let stored = tx
        .get_each::<MessageTable>(&key(covered.message_id.as_lossless()))?
        .is_some_and(|row| {
            row.map_or(true, |row| {
                row.session_id == *owner && row.seq == covered.seq.get()
            })
        });
    if !stored {
        return Ok(0);
    }
    let prefix = key(&digest);
    let mut naming = Vec::new();
    let mut after = None;
    loop {
        let page = tx.index_range_each::<JobTable>(
            "session_compaction_job_manifest_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: PROTECTION_PAGE,
            },
        )?;
        let Some((last, _)) = page.last() else {
            break;
        };
        after = Some(last.clone());
        naming.extend(
            page.into_iter()
                .filter_map(|(_, row)| row.ok())
                .filter(|job| job.session_id == *owner && job.status.as_str() == Some("ended"))
                .map(|job| job.id),
        );
    }
    let mut protected = 0;
    for id in naming {
        protected += usize::from(replace_digest(tx, &id, &digest, now)?);
    }
    Ok(protected)
}

/// An ended job and the digest of the summary it names.
type Exposed = (LosslessString, LosslessString);

/// One page of ended jobs that name a summary whose last original message is still stored.
fn exposed(
    snapshot: &Snapshot,
    after: Option<&[u8]>,
) -> Result<(Vec<Exposed>, Option<Vec<u8>>), Error> {
    let page = crate::skip::page::<JobTable>(snapshot, after, PROTECTION_PAGE, PROTECTION)?;
    let mut found = Vec::new();
    for job in page.records {
        let Some(digest) = job
            .manifest_digest
            .filter(|_| job.status.as_str() == Some("ended"))
        else {
            continue;
        };
        let covered = crate::skip::get::<ManifestTable>(snapshot, &key(&digest), PROTECTION)?
            .and_then(|row| context_manifest::parse_manifest(row.content.value()).ok())
            .and_then(|manifest| manifest.summary)
            .map(|summary| summary.covered_through);
        let Some(covered) = covered else {
            continue;
        };
        let seq = covered.seq.get();
        let stored = ycoding_store::session::message_cursors(
            snapshot,
            &job.session_id,
            Bound::Included(seq),
            Bound::Included(seq),
            IndexOrder::Ascending,
            None,
            1,
        )?;
        if stored
            .first()
            .is_some_and(|cursor| cursor.primary_key == key(covered.message_id.as_lossless()))
        {
            found.push((job.id, digest));
        }
    }
    Ok((found, page.next))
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
            if [
                manifest_digest.clone(),
                context_manifest::payload_digest(&receipt(
                    &row.id,
                    &manifest_digest.as_str().into(),
                )),
            ]
            .iter()
            .any(|digest| {
                row.manifest_digest
                    .as_ref()
                    .and_then(|value| value.as_str())
                    == Some(digest)
            }) {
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
            row.trigger.as_str() != Some("manual"),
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
    if let Some(basis) = &input.basis
        && !source_holds(
            tx.get::<ycoding_store::resources::KvTable>(&key(&source_key(&row.session_id)))?,
            basis,
        )
    {
        return Ok(conflict(
            identity,
            "Compaction source changed in canonical Session history",
        ));
    }
    if let Some(fence) = &input.fence
        && !fence(tx, manifest)?
    {
        return Ok(conflict(identity, PROTECTED_STATE_CHANGED));
    }
    let digest_key = LosslessString::from(manifest_digest.as_str());
    let content = Document::new(manifest.encode())?;
    ycoding_store::session::hold_manifest(tx, &digest_key)?;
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
    let receipt = write_receipt(tx, &row.id, &digest_key, input.now)?;
    let ended = Job {
        status: "ended".into(),
        lease_owner: None,
        lease_expires_at: None,
        manifest_digest: Some(receipt),
        time_ended: Some(input.now),
        ..row
    };
    remove_source(tx, &ended.session_id)?;
    clear_running(tx, &ended.session_id)?;
    JobTable::put(tx, &ended)?;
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
    if row.status.as_str() == Some("running") {
        remove_source(tx, &row.session_id)?;
        clear_running(tx, &row.session_id)?;
    }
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
    for exclusion in &manifest.exclusions {
        let target = tuple_key(&[
            KeyPart::String(&row.session_id),
            KeyPart::String(&exclusion.target_key().into()),
        ]);
        for old in tx.index::<ExclusionTable>(
            "session_context_exclusion_current_target_idx",
            &target,
            None,
            1,
        )? {
            tx.delete::<ExclusionTable>(&ExclusionTable::primary_key(&old))?;
        }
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
    ycoding_store::resources::invalidate_continuation(tx, &row.session_id, revision, now)?;
    ycoding_store::resources::cover_state(
        tx,
        &row.session_id,
        revision,
        manifest
            .summary
            .as_ref()
            .map_or(manifest.covered_through.seq.get(), |summary| {
                summary.covered_through.seq.get()
            }),
    )
}

fn is_unfinished(row: &Job) -> bool {
    row.legacy_input_id.is_none() && matches!(row.status.as_str(), Some("pending" | "running"))
}

fn unfinished(
    snapshot: &Snapshot,
    status: &str,
    after: Option<&IndexCursor>,
) -> Result<(Vec<LosslessString>, Option<IndexCursor>), Error> {
    let mut found = Vec::new();
    let mut next = None;
    snapshot.index_range_visit::<JobTable>(
        "session_compaction_job_recovery_idx",
        IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: Some(&key(&status.into())),
            order: IndexOrder::Ascending,
            after,
            limit: RECOVERY_PAGE,
        },
        |cursor, row| {
            match row {
                Ok(row) => found.extend(is_unfinished(&row).then_some(row.id)),
                Err(error) => tracing::warn!(%error, "one interrupted compaction is unreadable"),
            }
            next = Some(cursor);
            Ok(ControlFlow::Continue(()))
        },
    )?;
    Ok((found, next))
}

pub(super) fn leased(tx: &mut Write<'_>, job: &Job) -> Result<bool, Error> {
    let held = tx.get::<JobTable>(&key(&job.id))?.is_some_and(|row| {
        row.session_id == job.session_id
            && row.status.as_str() == Some("running")
            && row.lease_owner.is_some()
            && row.lease_owner == job.lease_owner
    });
    Ok(held
        && tx
            .get::<SessionTable>(&key(&job.session_id))?
            .is_some_and(|row| row.time_removed.is_none()))
}

fn active(tx: &mut Write<'_>, session: &LosslessString) -> Result<Vec<Job>, Error> {
    let pending = tuple_key(&[
        KeyPart::String(&"pending".into()),
        KeyPart::Null,
        KeyPart::String(session),
    ]);
    let mut rows = Vec::from_iter(running_job(tx, session)?);
    let mut after = None;
    loop {
        let page = tx.index_range_each::<JobTable>(
            "session_compaction_job_recovery_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&pending),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 128,
            },
        )?;
        let Some((last, _)) = page.last() else {
            break;
        };
        after = Some(last.clone());
        rows.extend(
            page.into_iter()
                .filter_map(|(_, row)| row.ok())
                .filter(|row| row.session_id == *session && row.legacy_input_id.is_none()),
        );
    }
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

pub(super) fn new_id() -> Result<session_compaction::Id, Error> {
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
    let current = if event.type_.as_str() == Some("session.compaction.admitted.2") {
        None
    } else {
        current(tx, &job)?
    };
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

fn current(tx: &mut Write<'_>, job: &Job) -> Result<Option<Current>, Error> {
    let prefix = tuple_key(&[
        KeyPart::String(&job.session_id),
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
        let Some(last) = rows.last() else {
            return Ok(None);
        };
        after = Some(last.cursor.clone());
        let older = last.record.time_created < job.time_created;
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
            if text(&found) == job.id {
                return Ok(Some((row, found, base, pressure)));
            }
        }
        if older {
            return Ok(None);
        }
    }
}
