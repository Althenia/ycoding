use super::{
    Arm, Guidance, Probe, Stop, Summary, Task,
    budget::{self, Lease, Locked, MAX_CALLS},
    digest,
    dispatch::token_count,
    now,
};
use crate::{
    exec,
    session::{
        execution::Execution, info, key, lifecycle, projector, prompt_cache, provider_request,
        store::Service, usage_activity, usage_attribution::Reader,
    },
    tools::policy::helper::Resolved,
};
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::{
    ops::Bound,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use ycoding_ai::llm;
use ycoding_schema::{
    JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder, location, model, permission,
    session,
};
use ycoding_store::{
    Client, Error, IndexEntry, IndexOrder, IndexQuery, TableSpec, WeakClient, Write,
    coordination::{GroupTable, MemberTable},
    resources::{KvTable, Request, RequestTable, get_kv, remove_kv, set_kv},
    session::{
        Document, Event, EventTable, NewEvent, PendingTable, SequenceTable, Session, SessionTable,
        TaskTable, collection::PENDING_ORDER,
    },
};

const OWNER: &str = "refinement.owner.1";
const FOREIGN: &str = "Refinement owner changed";

fn storage(error: Error) -> Stop {
    match error {
        Error::Rejected(FOREIGN) => Stop::Scope,
        _ => Stop::Storage,
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PendingProbe {
    request: String,
    arm: Arm,
    guidance: Vec<Guidance>,
    route: String,
    system: String,
    tools: String,
    pub(super) tokens: u64,
    pub(super) cost: u64,
}

fn route(model: &model::Ref, route: &str, account: Option<&str>) -> String {
    digest(&prompt_cache::canonical_json(
        &ObjectEncoder::new()
            .field("model", model)
            .field("route", route)
            .optional("account", &account.map(LosslessString::from))
            .finish(),
    ))
}

pub(super) fn prepare_probe(
    arm: Arm,
    guidance: &[Guidance],
    resolved: &Resolved,
    request: &llm::Request,
    tokens: u64,
    cost: u64,
) -> Result<(ycoding_schema::provider_request::Id, PendingProbe), Stop> {
    let id = provider_request::new_id().map_err(storage)?;
    let slot = PendingProbe {
        request: digest(id.as_lossless().as_str().ok_or(Stop::Storage)?),
        arm,
        guidance: guidance.to_vec(),
        route: route(
            &resolved.selection,
            &resolved.model.route.id,
            resolved.account_identity.as_deref(),
        ),
        system: prompt_cache::system_digest(&request.system),
        tools: prompt_cache::tool_digest(&request.tools),
        tokens,
        cost,
    };
    Ok((id, slot))
}

fn take_receipt(entries: &mut Vec<Request>, expected: &str) -> Result<Option<Request>, Stop> {
    let mut matches = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.id.as_str().is_some_and(|id| digest(id) == expected));
    let Some((index, _)) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err(Stop::MissingReceipt);
    }
    Ok(Some(entries.swap_remove(index)))
}

pub(super) fn unmatched(row: &Summary, mut entries: Vec<Request>) -> Result<Vec<Request>, Stop> {
    for probe in &row.probes {
        let id = probe.receipt.as_deref().ok_or(Stop::MissingReceipt)?;
        let entry = take_receipt(&mut entries, id)?.ok_or(Stop::MissingReceipt)?;
        if entry.attempts != i64::from(probe.attempts)
            || entry.source.as_str() != Some("harness-probe")
        {
            return Err(Stop::MissingReceipt);
        }
    }
    Ok(entries)
}

impl PendingProbe {
    fn matches(&self, entry: &Request, id: &session::Id, agent: &LosslessString) -> bool {
        entry.source.as_str() == Some("harness-probe")
            && &entry.session_id == id.as_lossless()
            && &entry.agent == agent
            && entry.input_id.is_none()
            && entry.assistant_message_id.is_none()
            && entry.usage_anchor.is_none()
            && entry.system_digest.as_str() == Some(self.system.as_str())
            && entry.tool_digest.as_str() == Some(self.tools.as_str())
            && entry.route_id.as_str().is_some_and(|route_id| {
                let account = entry
                    .connection_identity_digest
                    .as_ref()
                    .map(LosslessString::as_str);
                account != Some(None)
                    && entry
                        .model
                        .domain()
                        .is_ok_and(|model| route(&model, route_id, account.flatten()) == self.route)
            })
            && entry.measurement().is_some_and(|v| v.version == 2)
            && (0..=1).contains(&entry.attempts)
    }

    pub(super) fn take(
        &self,
        entries: &mut Vec<Request>,
        id: &session::Id,
        agent: &LosslessString,
    ) -> Result<Option<Request>, Stop> {
        let entry = take_receipt(entries, &self.request)?;
        if entry
            .as_ref()
            .is_some_and(|entry| !self.matches(entry, id, agent))
        {
            return Err(Stop::MissingReceipt);
        }
        Ok(entry)
    }
}

pub(super) fn settle(
    row: &mut Summary,
    mut probe: Probe,
    entry: &Request,
    sent: Option<u32>,
) -> Result<Option<Stop>, Stop> {
    probe.receipt = entry.id.as_str().map(digest);
    probe.attempts = u32::try_from(entry.attempts).map_err(|_| Stop::MissingReceipt)?;
    let v = entry.measurement().ok_or(Stop::MissingReceipt)?;
    if entry.usage_reported == Some(1) && v.reported_attempts == 1 {
        probe.tokens = token_count(entry);
        if v.priced_attempts == 1 && v.known_cost == entry.cost {
            probe.cost_microusd = entry
                .cost
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| (v * 1_000_000.0).ceil() as i64);
        }
    }
    let outcome = entry.outcome.as_ref().and_then(LosslessString::as_str);
    if outcome != Some("completed") {
        probe.verified = None;
        probe.stop.get_or_insert(if outcome == Some("cancelled") {
            Stop::Cancelled
        } else {
            Stop::ProviderFailed
        });
    }
    if sent.is_none() {
        probe.verified = None;
        probe.stop.get_or_insert(Stop::Interrupted);
    } else if probe.attempts != 1 || probe.receipt.is_none() || sent != Some(probe.attempts) {
        probe.verified = None;
        probe.stop.get_or_insert(Stop::MissingReceipt);
    }
    if probe.tokens.is_none() || probe.cost_microusd.is_none() {
        probe.stop.get_or_insert(Stop::MissingUsage);
    }
    row.in_flight = row.in_flight.checked_sub(1).ok_or(Stop::MissingReceipt)?;
    row.attempts = row.attempts.saturating_add(probe.attempts);
    row.tokens = row
        .tokens
        .zip(probe.tokens)
        .and_then(|(a, b)| a.checked_add(b));
    row.cost_microusd = row
        .cost_microusd
        .zip(probe.cost_microusd)
        .and_then(|(a, b)| a.checked_add(b));
    let reason = probe.stop;
    row.probes.push(probe);
    Ok(reason)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    session: String,
    creation: String,
    created: i64,
    payload: String,
    repository: String,
    task: String,
    revision: String,
    previous: Option<String>,
}

impl Marker {
    fn new(event: &NewEvent, task: &Task, locked: &Locked) -> Result<Self, Stop> {
        let path = JsonPath::default();
        let fields = ObjectDecoder::new(&event.data, &path).map_err(|_| Stop::Scope)?;
        let id: session::Id = fields.field("sessionID").map_err(|_| Stop::Scope)?;
        let location: location::Ref = fields.field("location").map_err(|_| Stop::Scope)?;
        let rules: permission::Ruleset =
            fields.field("permissionCeiling").map_err(|_| Stop::Scope)?;
        let directory = location
            .directory
            .as_lossless()
            .as_str()
            .ok_or(Stop::Scope)?;
        if id.as_lossless() != &event.aggregate_id
            || event.type_.as_str() != Some("session.created.2")
            || fields.field::<session::Scope>("scope") != Ok(session::Scope::Bound)
            || fields.optional::<session::Id>("parentID") != Ok(None)
            || fields.field::<LosslessString>("title") != Ok("Harness² local refinement".into())
            || fields.field::<f64>("created") != Ok(event.created as f64)
            || fields.field::<model::Ref>("model").is_err()
            || fields.field::<LosslessString>("agent").is_err()
            || !matches!(rules.as_slice(), [rule] if rule.action.as_str() == Some("*") && rule.resource.as_str() == Some("*") && rule.effect.0.as_str() == Some("deny"))
            || std::fs::canonicalize(directory).map_err(|_| Stop::Scope)? != task.root
        {
            return Err(Stop::Scope);
        }
        Ok(Self {
            session: event.aggregate_id.as_str().ok_or(Stop::Scope)?.to_owned(),
            creation: event.id.as_str().ok_or(Stop::Scope)?.to_owned(),
            created: event.created,
            payload: digest(&prompt_cache::canonical_json(&event.data)),
            repository: task.repository().to_owned(),
            task: task.id().to_owned(),
            revision: digest(task.revision()),
            previous: locked.state.rows.last().map(|r| r.id.clone()),
        })
    }

    fn bytes(&self, client: &Client, directory: &Path) -> Result<Vec<u8>, Stop> {
        let db = client.metadata();
        serde_json::to_vec(&(
            OWNER,
            db.database_identity,
            db.generation,
            directory.as_os_str().as_encoded_bytes(),
            self,
        ))
        .map_err(|_| Stop::Storage)
    }

    fn seal(&self, client: &Client, directory: &Path) -> Result<String, Stop> {
        let tag = hmac::sign(&budget::key(directory)?, &self.bytes(client, directory)?);
        serde_json::to_string(&(self, tag.as_ref())).map_err(|_| Stop::Storage)
    }

    fn open(value: &str, client: &Client, directory: &Path) -> Result<Self, Stop> {
        let (marker, tag): (Self, [u8; 32]) =
            serde_json::from_str(value).map_err(|_| Stop::Storage)?;
        hmac::verify(
            &budget::key(directory)?,
            &marker.bytes(client, directory)?,
            &tag,
        )
        .map_err(|_| Stop::Scope)?;
        Ok(marker)
    }
}

#[derive(Clone)]
pub struct Owner {
    marker: Arc<Marker>,
    sealed: Arc<str>,
    client: WeakClient,
    directory: PathBuf,
    lease: Arc<Lease>,
}

impl Owner {
    pub(super) fn key(&self) -> String {
        digest(&self.sealed)
    }

    pub(super) fn lease(&self, directory: &Path, task: &Task) -> Result<Arc<Lease>, Stop> {
        if self.directory != directory
            || self.marker.task != task.id()
            || self.marker.repository != task.repository()
            || self.marker.revision != digest(task.revision())
        {
            return Err(Stop::Scope);
        }
        Ok(self.lease.clone())
    }

    pub(super) fn check(&self, client: &Client, id: &session::Id) -> Result<(), Stop> {
        if !self.client.refers_to(client)
            || id.as_lossless().as_str() != Some(self.marker.session.as_str())
        {
            return Err(Stop::Scope);
        }
        let mut snapshot = client.snapshot().map_err(storage)?;
        let state = State::read(&mut snapshot, id, &self.sealed).map_err(storage)?;
        state.validate(&self.marker)?;
        state.session.is_some().then_some(()).ok_or(Stop::Scope)
    }
}

pub async fn begin_owner(
    data: &Path,
    store: &Service,
    task: &Task,
    event: &NewEvent,
) -> Result<Owner, Stop> {
    Task::check_pressure(Some(store), Duration::ZERO)?;
    let data = data.to_owned();
    let task = task.clone();
    let event = event.clone();
    let client = store.client.clone();
    let (owner, control) = exec::spawn_blocking(move || {
        let locked = Locked::acquire(&data, &task, None)?;
        let marker = Marker::new(&event, &task, &locked)?;
        let sealed = marker.seal(&client, &locked.directory)?;
        Ok::<_, Stop>((
            Owner {
                marker: Arc::new(marker),
                sealed: sealed.into(),
                client: client.downgrade(),
                directory: locked.directory,
                lease: locked.owner,
            },
            locked.control,
        ))
    })
    .await
    .map_err(|_| Stop::Storage)??;
    let claim = owner.clone();
    store
        .client
        .submit(move |tx| {
            let _control = control;
            let id = key(&claim.marker.session.as_str().into());
            if tx.get::<KvTable>(&key(&OWNER.into()))?.is_some() {
                return Ok(Err(Stop::Busy));
            }
            if tx.get::<SessionTable>(&id)?.is_some()
                || tx.get::<SequenceTable>(&id)?.is_some()
                || tx
                    .get::<EventTable>(&key(&claim.marker.creation.as_str().into()))?
                    .is_some()
            {
                return Ok(Err(Stop::RepeatedOwner));
            }
            set_kv(
                tx,
                &OWNER.into(),
                &Document::new(JsonValue::String(claim.sealed.as_ref().into()))?,
                claim.marker.created,
            )?;
            Ok(Ok(()))
        })
        .map_err(storage)?
        .await
        .map_err(storage)??;
    Ok(owner)
}

struct Commit<'a, 'b>(&'a mut Write<'b>);

impl Reader for Commit<'_, '_> {
    fn get<T: TableSpec>(&mut self, key: &[u8]) -> Result<Option<T::Record>, Error> {
        self.0.get::<T>(key)
    }

    fn range<T: TableSpec>(
        &mut self,
        index: &str,
        query: IndexQuery<'_>,
    ) -> Result<Vec<IndexEntry<T::Record>>, Error> {
        self.0.index_range::<T>(index, query)
    }
}

#[derive(PartialEq)]
struct State {
    session: Option<Session>,
    events: Vec<Event>,
    receipts: Vec<Request>,
}

impl State {
    fn read(reader: &mut impl Reader, id: &session::Id, sealed: &str) -> Result<Self, Error> {
        let prefix = key(id.as_lossless());
        let query = |limit| IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: Some(&prefix),
            order: IndexOrder::Ascending,
            after: None,
            limit,
        };
        let marker = reader
            .get::<KvTable>(&key(&OWNER.into()))?
            .ok_or(Error::Rejected(FOREIGN))?;
        if !matches!(marker.value.value(), JsonValue::String(v) if v.as_str() == Some(sealed))
            || reader.get::<TaskTable>(&prefix)?.is_some()
            || !reader
                .range::<PendingTable>(PENDING_ORDER, query(1))?
                .is_empty()
            || !reader
                .range::<SessionTable>("session_parent_idx", query(1))?
                .is_empty()
            || !reader
                .range::<GroupTable>("coordination_group_master_idx", query(1))?
                .is_empty()
            || !reader
                .range::<MemberTable>("coordination_member_session_idx", query(1))?
                .is_empty()
        {
            return Err(Error::Rejected(FOREIGN));
        }
        let session = reader.get::<SessionTable>(&prefix)?;
        let sequence = reader.get::<SequenceTable>(&prefix)?;
        if session.is_some() != sequence.is_some()
            || sequence.as_ref().is_some_and(|seq| {
                seq.owner_id.is_some() || !(0..=i64::from(MAX_CALLS) + 1).contains(&seq.seq)
            })
        {
            return Err(Error::Rejected(FOREIGN));
        }
        let events = reader
            .range::<EventTable>("event_aggregate_seq_idx", query(MAX_CALLS as usize + 3))?
            .into_iter()
            .map(|entry| entry.record)
            .collect::<Vec<_>>();
        if events.len() != sequence.map_or(0, |seq| seq.seq as usize + 1) {
            return Err(Error::Rejected(FOREIGN));
        }
        let receipts = reader
            .range::<RequestTable>(
                provider_request::REQUEST_ORDER,
                query(MAX_CALLS as usize + 1),
            )?
            .into_iter()
            .map(|entry| entry.record)
            .collect();
        Ok(Self {
            session,
            events,
            receipts,
        })
    }

    fn validate(&self, marker: &Marker) -> Result<(), Stop> {
        let Some(session) = &self.session else {
            return self.receipts.is_empty().then_some(()).ok_or(Stop::Scope);
        };
        let owner = info::from_row(session).map_err(storage)?;
        let created = self.events.first().ok_or(Stop::Scope)?;
        let expected = ObjectEncoder::new()
            .field("sessionID", &owner.id)
            .field("projectID", &owner.project_id)
            .field("scope", &owner.scope)
            .field("location", &owner.location)
            .optional("agent", &owner.agent)
            .optional("model", &owner.model)
            .optional("permissionCeiling", &owner.permission_ceiling)
            .field("title", &owner.title)
            .field("created", &(session.time_created as f64))
            .finish();
        if created.id.as_str() != Some(marker.creation.as_str())
            || created.created != marker.created
            || created.type_.as_str() != Some("session.created.2")
            || created.data != expected
            || digest(&prompt_cache::canonical_json(&expected)) != marker.payload
            || session.parent_id.is_some()
            || session.fork_session_id.is_some()
            || session.revert.is_some()
            || session.time_archived.is_some()
            || session.time_removed.is_some()
            || session.time_pinned.is_some()
            || session.time_suspended.is_some()
            || session.autonomy.is_some()
            || session.origin.is_some()
        {
            return Err(Stop::Scope);
        }
        let mut events = self.events.iter().skip(1);
        if let Some(binding) = &session.profile_binding {
            let event = events.next().ok_or(Stop::Scope)?;
            if event.type_.as_str() != Some("session.profile.bound.1")
                || event.created != marker.created
                || event.data
                    != ObjectEncoder::new()
                        .field("sessionID", &session.id)
                        .field("binding", binding.value())
                        .finish()
            {
                return Err(Stop::Scope);
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for event in events {
            if event.type_.as_str() != Some("session.provider.request.recorded.3") {
                return Err(Stop::Scope);
            }
            let JsonValue::Object(data) = &event.data else {
                return Err(Stop::MissingReceipt);
            };
            let Some(JsonValue::String(id)) = data.get(&"id".into()) else {
                return Err(Stop::MissingReceipt);
            };
            if !seen.insert(id)
                || !self.receipts.iter().any(|entry| {
                    &entry.id == id
                        && entry.source.as_str() == Some("harness-probe")
                        && entry.session_id == session.id
                        && Some(&entry.agent) == session.agent.as_ref()
                        && Some(&entry.model) == session.model.as_ref()
                })
            {
                return Err(Stop::MissingReceipt);
            }
        }
        if seen.len() != self.receipts.len() {
            return Err(Stop::MissingReceipt);
        }
        Ok(())
    }
}

fn reconcile(
    locked: &mut Locked,
    state: &State,
    marker: &Marker,
    owner: &str,
    id: &session::Id,
) -> Result<bool, Stop> {
    let journal = &mut locked.state;
    let Some(row) = journal
        .rows
        .last_mut()
        .filter(|row| row.owner_key.as_deref() == Some(owner))
    else {
        if journal.rows.last().map(|row| &row.id) != marker.previous.as_ref()
            || !state.receipts.is_empty()
            || !journal.pending.is_empty()
        {
            return Err(Stop::Scope);
        }
        return Ok(false);
    };
    let session = state.session.as_ref().ok_or(Stop::Scope)?;
    if row.repository != marker.repository
        || row.task_id != marker.task
        || row.snapshot != marker.revision
    {
        return Err(Stop::Scope);
    }
    let agent = session.agent.as_ref().ok_or(Stop::Scope)?;
    let mut entries = unmatched(row, state.receipts.clone())?;
    if row.finished_ms.is_some() {
        return if entries.is_empty() {
            Ok(false)
        } else {
            Err(Stop::MissingReceipt)
        };
    }
    if row.in_flight as usize != journal.pending.len() {
        return Err(Stop::MissingReceipt);
    }
    let mut cancelled = false;
    for slot in journal.pending.drain(..) {
        let Some(entry) = slot.take(&mut entries, id, agent)? else {
            continue;
        };
        let probe = Probe {
            arm: slot.arm,
            guidance: slot.guidance,
            receipt: None,
            attempts: 0,
            verified: None,
            tokens: None,
            cost_microusd: None,
            elapsed_ms: entry
                .timing
                .as_ref()
                .and_then(|t| t.domain().ok()?.total_ms)
                .map(|v| v.get() as u64),
            stop: None,
        };
        cancelled |= settle(row, probe, &entry, None)? == Some(Stop::Cancelled);
    }
    if !entries.is_empty() {
        return Err(Stop::MissingReceipt);
    }
    budget::recover(&locked.directory, std::slice::from_mut(row))?;
    if cancelled {
        row.stop = Some(Stop::Cancelled);
    }
    Ok(true)
}

pub async fn recover(data: &Path, client: &Client) -> Result<bool, Stop> {
    let data = data.to_owned();
    let reader = client.clone();
    let prepared = exec::spawn_blocking(move || {
        let Some(record) =
            get_kv(&reader.snapshot().map_err(storage)?, &OWNER.into()).map_err(storage)?
        else {
            return Ok(None);
        };
        let JsonValue::String(value) = record.value() else {
            return Err(Stop::Storage);
        };
        let sealed = value
            .as_str()
            .filter(|s| s.len() <= 2048)
            .ok_or(Stop::Storage)?;
        let mut locked = Locked::interrupted(&data)?;
        let marker = Marker::open(sealed, &reader, &locked.directory)?;
        let id = session::Id::new(marker.session.as_str()).map_err(|_| Stop::Scope)?;
        let state =
            State::read(&mut reader.snapshot().map_err(storage)?, &id, sealed).map_err(storage)?;
        state.validate(&marker)?;
        let activity = usage_activity::snapshot(&reader);
        if Execution::global().is_some_and(|current| current.is_active(&id))
            || activity
                .requests
                .iter()
                .chain(&activity.contributors)
                .any(|(session, _)| session == &id)
        {
            return Err(Stop::Busy);
        }
        if reconcile(&mut locked, &state, &marker, &digest(sealed), &id)? {
            locked.state.write(&locked.directory)?;
        }
        Ok(Some((
            locked.control,
            locked.owner,
            id,
            state,
            sealed.to_owned(),
        )))
    })
    .await
    .map_err(|_| Stop::Storage)??;
    let Some((control, owner, id, state, sealed)) = prepared else {
        return Ok(false);
    };
    let (retired, _leases) = client
        .submit(move |tx| {
            if State::read(&mut Commit(tx), &id, &sealed)? != state {
                return Err(Error::Rejected(FOREIGN));
            }
            if state.session.is_some() {
                let event = lifecycle::workspace_removal(
                    &id,
                    projector::random_event_id()?.into_lossless(),
                    now(),
                );
                projector::append(tx, &event)?;
            }
            Ok((remove_kv(tx, &OWNER.into())?, (control, owner)))
        })
        .map_err(storage)?
        .await
        .map_err(storage)?;
    Ok(retired)
}
