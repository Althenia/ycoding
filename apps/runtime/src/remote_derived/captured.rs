use super::target;
use crate::{
    Core, Environment, convert,
    dispatch::{Failure, Invocation},
};
use futures_util::{
    FutureExt,
    future::{BoxFuture, Shared, WeakShared},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, OnceLock, PoisonError, Weak},
    time::Duration,
};
use ycoding_core::{
    regexp::{Budget, RegExp},
    session::{
        captured_changes::{Attribution, CursorDigest, changed_message},
        orchestration,
    },
    ycoding_schema::{
        DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder,
        parse_json, session,
        session_captured_changes::{File, Input, InputType, Tool},
        stringify_json,
    },
};
use ycoding_protocol::v5;

const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;
const MAX_CAPTURE_FLIGHTS: usize = 8;
const OWNERSHIP_CHANGED: &str = "Captured ownership changed";
const MAX_CHARS: usize = 512_000;
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

type ReadFuture = BoxFuture<'static, Result<Arc<Captured>, Failure>>;
type Flight = Shared<ReadFuture>;

pub(crate) struct Cache {
    state: Mutex<State>,
    observed: see::sync::Sender<u64>,
    projection_observation: OnceLock<ycoding_core::ycoding_store::ProjectionObservation>,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            observed: see::sync::Sender::new(0),
            projection_observation: OnceLock::new(),
        }
    }
}

#[derive(Default)]
struct State {
    clock: u64,
    floor: u64,
    activity: BTreeMap<LosslessString, u64>,
    changes: BTreeMap<u64, (LosslessString, i64)>,
    entries: BTreeMap<session::Id, Arc<Captured>>,
    order: VecDeque<session::Id>,
    flights: BTreeMap<(session::Id, String, u64), WeakShared<ReadFuture>>,
    watches: BTreeMap<session::Id, Watch>,
}

struct Watch {
    source: Weak<dyn Send + Sync>,
    signal: async_channel::Sender<()>,
    revoked: Option<(i32, &'static str)>,
}

impl State {
    fn mark(&mut self, id: LosslessString, seq: i64) {
        self.clock += 1;
        if id.heap_bytes() > 2048 {
            self.floor = self.clock;
            return;
        }
        self.activity.insert(id.clone(), self.clock);
        self.changes.insert(self.clock, (id, seq));
        if self.changes.len() > 4096
            && let Some((at, (id, _))) = self.changes.pop_first()
        {
            if self.activity.get(&id) == Some(&at) {
                self.activity.remove(&id);
            }
            self.floor = self.floor.max(at);
        }
    }
    fn revision(&self, id: &session::Id) -> u64 {
        self.activity
            .get(id.as_lossless())
            .copied()
            .unwrap_or_default()
            .max(self.floor)
    }
    fn changed(&self, id: &session::Id, read_at: u64) -> bool {
        self.revision(id) > read_at
    }
}

impl Cache {
    pub(crate) fn attach(client: &ycoding_core::ycoding_store::Client) -> Arc<Self> {
        let initial_position = client.projection_position();
        let cache = Arc::new(Self {
            state: Mutex::default(),
            observed: see::sync::Sender::new(initial_position),
            projection_observation: OnceLock::new(),
        });
        let weak = Arc::downgrade(&cache);
        let observation = client.observe_projections(move |tables, keys, _, position| {
            let Some(cache) = weak.upgrade() else {
                return false;
            };
            if !tables.contains(&"session_message") {
                cache.observed(position);
                return true;
            }
            let mut state = cache.state.lock().unwrap_or_else(PoisonError::into_inner);
            let before = state.clock;
            let floor = state.floor;
            for (_, key) in keys
                .iter()
                .filter(|(name, _)| *name == "session_message_session_seq_idx")
            {
                if let Some((owner, seq)) = changed_message(key) {
                    if !state.watches.is_empty()
                        && state.activity.get(&owner).is_none_or(|at| *at <= before)
                        && let Ok(id) = session::Id::new(owner.clone())
                    {
                        for (root, watch) in &state.watches {
                            if root == &id
                                || state
                                    .entries
                                    .get(root)
                                    .is_some_and(|entry| entry.members.contains_key(&id))
                            {
                                let _ = watch.signal.try_send(());
                            }
                        }
                    }
                    state.mark(owner, seq);
                } else {
                    state.clock += 1;
                    state.floor = state.clock;
                }
            }
            if state.floor > floor {
                for (root, watch) in &state.watches {
                    if state
                        .entries
                        .get(root)
                        .is_some_and(|entry| entry.read_at < state.floor)
                    {
                        let _ = watch.signal.try_send(());
                    }
                }
            }
            cache.observed(position);
            true
        });
        let _ = cache.projection_observation.set(observation);
        cache
    }

    fn observed(&self, position: u64) {
        let _ = self.observed.send_if_modified(|seen| {
            if position > *seen {
                *seen = position;
                true
            } else {
                false
            }
        });
    }

    async fn await_observed(&self, position: u64) -> Result<(), Failure> {
        let mut receiver = self.observed.subscribe();
        if *receiver.borrow() >= position {
            return Ok(());
        }
        match ycoding_core::exec::timeout(
            Duration::from_secs(2),
            receiver.wait_for(|seen| *seen >= position),
        )
        .await
        {
            Ok(Ok(_)) => Ok(()),
            _ => Err(target::error(10, "Captured projection unavailable")),
        }
    }

    fn watch(&self, entry: &Arc<Captured>, environment: &Arc<Environment>) {
        let id = &entry.owner.id;
        let environment = Arc::downgrade(environment);
        let source: Weak<dyn Send + Sync> = environment.clone();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !state
            .entries
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, entry))
        {
            return;
        }
        state.order.retain(|key| key != id);
        state.order.push_back(id.clone());
        if state
            .watches
            .get(id)
            .is_some_and(|watch| watch.source.ptr_eq(&source) && !watch.signal.is_closed())
        {
            return;
        }
        let (signal, pending) = async_channel::bounded(1);
        if let Ok(worker) =
            ycoding_core::exec::try_spawn_on_pool(refresh(environment, id.clone(), pending))
        {
            worker.detach();
            if check_activity(&state, entry).is_err() {
                let _ = signal.try_send(());
            }
            state.watches.insert(
                id.clone(),
                Watch {
                    source,
                    signal,
                    revoked: None,
                },
            );
        }
    }

    fn flight(
        &self,
        core: Core,
        owner: session::Info,
        epoch: String,
        expected: Option<&Arc<Captured>>,
    ) -> Flight {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.flights.retain(|_, flight| flight.upgrade().is_some());
        let id = owner.id.clone();
        let cached = state.entries.get(&id).cloned();
        if let Some(expected) = expected
            && !cached
                .as_ref()
                .is_some_and(|entry| Arc::ptr_eq(entry, expected))
        {
            return async { Err(target::error(15, "Captured changes changed while reading")) }
                .boxed()
                .shared();
        }
        if let Some((code, message)) = state.watches.get(&id).and_then(|watch| watch.revoked) {
            return async move { Err(target::error(code, message)) }
                .boxed()
                .shared();
        }
        if let Some(entry) = &cached
            && entry.epoch == epoch
            && (owner.parent_id.is_some() || entry.members.len() == entry.parent.children.len())
            && check_activity(&state, entry).is_ok()
        {
            let ready = entry.clone();
            return async move { Ok(ready) }.boxed().shared();
        }
        let read_at = state.clock;
        let revision = cached
            .iter()
            .flat_map(|entry| entry.members.keys())
            .fold(state.revision(&id), |latest, member| {
                latest.max(state.revision(member))
            });
        let key = (id, epoch.clone(), revision);
        if let Some(flight) = state.flights.get(&key).and_then(WeakShared::upgrade) {
            return flight;
        }
        if state.flights.len() >= MAX_CAPTURE_FLIGHTS {
            return async { Err(target::error(10, "Captured change read capacity reached")) }
                .boxed()
                .shared();
        }
        let flight = async move { load(&core, owner, epoch, read_at, cached).await }
            .boxed()
            .shared();
        if let Some(weak) = flight.downgrade() {
            state.flights.insert(key, weak);
        }
        flight
    }
    fn invalidate(&self, id: &session::Id) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let expired = state.entries.remove(id);
        state.watches.remove(id);
        state.order.retain(|entry| entry != id);
        drop(state);
        drop(expired);
    }
}

async fn refresh(source: Weak<Environment>, id: session::Id, pending: async_channel::Receiver<()>) {
    let identity: Weak<dyn Send + Sync> = source.clone();
    while pending.recv().await.is_ok() {
        let Some(environment) = source.upgrade() else {
            break;
        };
        let Some(core) = &environment.services.core else {
            break;
        };
        let cache = &core.captured;
        let prior = {
            let state = cache.state.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(entry) = state.entries.get(&id) else {
                break;
            };
            if pending.is_closed() || entry.epoch != environment.services.identity.source_epoch {
                break;
            }
            if check_activity(&state, entry).is_ok() {
                continue;
            }
            entry.clone()
        };
        let result = match target::verify_recorded_async(core, &id).await {
            Ok(owner) if !pending.is_closed() => {
                cache
                    .flight(core.clone(), owner, prior.epoch.clone(), Some(&prior))
                    .await
            }
            Ok(_) => break,
            Err(error) => Err(error),
        };
        if let Err(Failure::Connector { code, message }) = result
            && (code == 5 || message == OWNERSHIP_CHANGED)
        {
            let mut state = cache.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state
                .entries
                .get(&id)
                .is_some_and(|entry| Arc::ptr_eq(entry, &prior))
                && let Some(watch) = state.watches.get_mut(&id)
                && watch.source.ptr_eq(&identity)
            {
                watch.revoked = Some((code, message));
                state.entries.remove(&id);
            }
            break;
        }
    }
}

async fn project<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    let (send, receive) = futures_channel::oneshot::channel();
    ycoding_core::exec::submit_projection(move || {
        if !send.is_canceled() {
            let _ = send.send(job());
        }
    })
    .map_err(|_| target::error(10, "Captured projection capacity reached"))?;
    receive
        .await
        .map_err(|_| target::error(10, "Captured projection unavailable"))?
}

struct Inputs {
    projection: Attribution,
    items: Vec<Arc<Input>>,
    children: Vec<session::Id>,
    bytes: usize,
}

fn charge(remaining: &mut usize, bytes: usize) -> Result<(), Failure> {
    *remaining = remaining
        .checked_sub(bytes)
        .ok_or_else(|| target::error(10, "Captured change read exceeds byte budget"))?;
    Ok(())
}

struct Member {
    info: session::Info,
    inputs: Arc<Inputs>,
}

struct Captured {
    bytes: usize,
    epoch: String,
    read_at: u64,
    owner: session::Info,
    parent: Arc<Inputs>,
    members: BTreeMap<session::Id, Member>,
    summary: Arc<Summary>,
}

struct Summary {
    groups: Vec<Arc<Group>>,
    units: BTreeMap<LosslessString, Unit>,
    bytes: usize,
    digest: String,
}

struct Group {
    wire: v5::ConnectorCapturedGroup,
    chars: usize,
}

struct Unit {
    sources: Vec<Arc<Input>>,
    range: std::ops::Range<usize>,
    prefix: CursorDigest,
    bytes: usize,
}

pub async fn list(
    invocation: Invocation,
    request: v5::SessionCapturedChangesListRequest,
) -> Result<v5::SessionCapturedChangesListResult, Failure> {
    let owner = target::session_recorded_async(&invocation).await?;
    let core = invocation.core()?;
    tracing::debug!(session = %convert::readable(owner.id.as_lossless()), "captured read requested");
    let captured = match core
        .captured
        .flight(
            core.clone(),
            owner.clone(),
            invocation
                .environment
                .services
                .identity
                .source_epoch
                .clone(),
            None,
        )
        .await
    {
        Ok(captured) => captured,
        Err(error) => {
            core.captured.invalidate(&owner.id);
            return Err(error);
        }
    };
    if let Err(error) = stable(core, &captured).await {
        core.captured.invalidate(&owner.id);
        return Err(error);
    }
    let groups = &captured.summary.groups;
    let digest = &captured.summary.digest;
    let offset = match request.payload.cursor {
        Some(cursor) => decode_cursor(
            &convert::readable(&convert::domain(&cursor)?),
            digest,
            groups.len(),
        )?,
        None => 0,
    };
    if invocation.external.is_none() && invocation.mcp.is_none() {
        core.captured.watch(&captured, &invocation.environment);
    }
    let mut page = Vec::new();
    let mut page_chars = 2usize;
    for group in groups.iter().skip(offset).take(100) {
        let next_chars = page_chars
            .saturating_add(usize::from(!page.is_empty()))
            .saturating_add(group.chars);
        if !page.is_empty() && next_chars > MAX_CHARS {
            break;
        }
        page_chars = next_chars;
        page.push(group.wire.clone());
    }
    let next = offset + page.len();
    Ok(v5::SessionCapturedChangesListResult {
        data: v5::SessionCapturedChangesListResultData { items: page },
        cursor: (next < groups.len()).then(|| v5::SessionCapturedChangesListResultCursor {
            next: Some(convert::text(&encode(
                stringify_json(
                    &ObjectEncoder::new()
                        .field("offset", &(next as f64))
                        .field("digest", digest.as_str())
                        .finish(),
                )
                .as_bytes(),
            ))),
        }),
    })
}

async fn load(
    core: &Core,
    owner: session::Info,
    epoch: String,
    read_at: u64,
    cached: Option<Arc<Captured>>,
) -> Result<Arc<Captured>, Failure> {
    let cached = cached.filter(|entry| entry.epoch == epoch);
    if let Some(entry) = &cached
        && (entry.owner.parent_id != owner.parent_id || entry.owner.location != owner.location)
    {
        return Err(target::error(15, OWNERSHIP_CHANGED));
    }
    let mut remaining = MAX_CAPTURE_BYTES;
    charge(
        &mut remaining,
        owner.encode().heap_bytes() + size_of::<Captured>() + epoch.capacity(),
    )?;
    let parent = read(
        core,
        &owner.id,
        remaining,
        cached.as_ref().map(|entry| (entry.read_at, &entry.parent)),
    )
    .await?;
    charge(&mut remaining, parent.bytes)?;
    let mut members = BTreeMap::new();
    if owner.parent_id.is_none() {
        let eligible = |child: &session::Info| {
            child.parent_id.as_ref() == Some(&owner.id)
                && child
                    .agent
                    .as_ref()
                    .is_none_or(|agent| agent.as_str() != Some("btw"))
        };
        for id in parent.children.iter().cloned() {
            let previous = cached.as_ref().and_then(|entry| entry.members.get(&id));
            let child = match target::verify_recorded_async(core, &id).await {
                Ok(child) => child,
                Err(error @ Failure::Connector { code: 5, .. }) if previous.is_none() => {
                    let retained = core
                        .sessions
                        .get_cached_async(&id)
                        .await
                        .map_err(|_| target::error(10, "Session lifecycle unavailable"))?;
                    if retained.is_none_or(|entry| !eligible(&entry.info)) {
                        continue;
                    }
                    return Err(error);
                }
                Err(error) => return Err(error),
            };
            if !eligible(&child) {
                if previous.is_some() {
                    return Err(target::error(15, OWNERSHIP_CHANGED));
                }
                continue;
            }
            if previous.is_some_and(|member| {
                member.info.location != child.location || member.info.parent_id != child.parent_id
            }) {
                return Err(target::error(15, OWNERSHIP_CHANGED));
            }
            charge(
                &mut remaining,
                child.encode().heap_bytes() + size_of::<Member>() + id.as_lossless().heap_bytes(),
            )?;
            let inputs = read(
                core,
                &id,
                remaining,
                previous
                    .zip(cached.as_ref())
                    .map(|(member, entry)| (entry.read_at, &member.inputs)),
            )
            .await?;
            charge(&mut remaining, inputs.bytes)?;
            members.insert(
                id,
                Member {
                    info: child,
                    inputs,
                },
            );
        }
    }
    let unchanged = cached.as_ref().filter(|entry| {
        Arc::ptr_eq(&entry.parent, &parent)
            && entry.members.len() == members.len()
            && members.iter().all(|(id, member)| {
                entry
                    .members
                    .get(id)
                    .is_some_and(|previous| Arc::ptr_eq(&previous.inputs, &member.inputs))
            })
    });
    let summary = match unchanged {
        Some(entry) => entry.summary.clone(),
        None => {
            let children = members
                .iter()
                .map(|(id, member)| (id.clone(), member.inputs.clone()))
                .collect();
            let owner_id = owner.id.clone();
            let source = parent.clone();
            let previous = cached.as_ref().map(|entry| entry.summary.clone());
            project(move || {
                let summary = summarize(
                    &owner_id,
                    &source.items,
                    &children,
                    previous.as_deref(),
                    remaining,
                )?;
                tracing::debug!(session = %convert::readable(owner_id.as_lossless()), "captured summary built");
                Ok(Arc::new(summary))
            }).await?
        }
    };
    charge(&mut remaining, summary.bytes)?;
    let captured = Arc::new(Captured {
        bytes: MAX_CAPTURE_BYTES - remaining,
        epoch,
        read_at,
        owner,
        parent,
        members,
        summary,
    });
    stable(core, &captured).await?;
    let mut state = core
        .captured
        .state
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    check_activity(&state, &captured)?;
    if let Some(prior) = cached.as_ref()
        && !state
            .entries
            .get(&captured.owner.id)
            .is_some_and(|entry| Arc::ptr_eq(entry, prior))
    {
        return Ok(captured);
    }
    let mut expired = Vec::new();
    state.order.retain(|id| id != &captured.owner.id);
    state.order.push_back(captured.owner.id.clone());
    expired.extend(
        state
            .entries
            .insert(captured.owner.id.clone(), captured.clone()),
    );
    let mut bytes = state
        .entries
        .values()
        .map(|entry| entry.bytes)
        .sum::<usize>();
    while state.order.len() > 32 || bytes > MAX_CAPTURE_BYTES {
        let oldest = state.order.pop_front().expect("nonempty captured cache");
        state.watches.remove(&oldest);
        if let Some(old) = state.entries.remove(&oldest) {
            bytes -= old.bytes;
            expired.push(old);
        }
    }
    drop(state);
    drop(expired);
    Ok(captured)
}

async fn stable(core: &Core, captured: &Captured) -> Result<(), Failure> {
    for info in
        std::iter::once(&captured.owner).chain(captured.members.values().map(|member| &member.info))
    {
        let current = target::verify_recorded_async(core, &info.id).await?;
        if current.parent_id != info.parent_id
            || current.location != info.location
            || current.project_id != info.project_id
            || current.agent != info.agent
        {
            return Err(target::error(15, "Captured changes changed while reading"));
        }
    }
    let state = core
        .captured
        .state
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    check_activity(&state, captured)
}

fn check_activity(state: &State, captured: &Captured) -> Result<(), Failure> {
    if state.changed(&captured.owner.id, captured.read_at)
        || captured
            .members
            .keys()
            .any(|id| state.changed(id, captured.read_at))
    {
        return Err(target::error(15, "Captured changes changed while reading"));
    }
    Ok(())
}

#[cfg(test)]
mod unpatched_tests {
    use super::{File, patch};

    #[test]
    fn a_file_recorded_without_a_patch_is_listed_as_unavailable() {
        let recorded = File {
            file: Some("src/large.txt".into()),
            patch: "".into(),
            status: Some("modified".into()),
        };
        let (path, captured) = patch(&recorded)
            .ok()
            .flatten()
            .expect("the file stays listed");
        assert_eq!(path, "src/large.txt".into());
        assert_eq!(captured.unavailable, Some(true));
        assert_eq!(
            (captured.additions, captured.deletions, captured.status),
            (0, 0, 3)
        );
    }
}

#[cfg(test)]
mod cache_tests {
    use super::State;
    #[test]
    fn oversized_activity_keys_invalidate_without_retention() {
        let mut state = State::default();
        let key = format!("ses_{}", "x".repeat(64 * 1024));
        state.mark(key.into(), 1);
        assert!(state.activity.is_empty());
        assert_eq!(state.floor, state.clock);
    }

    #[test]
    fn activity_is_bounded_and_eviction_retains_an_invalidation_floor() {
        let mut state = State::default();
        state.mark("ses_changed".into(), 1);
        for index in 0..4096 {
            state.mark(format!("ses_other_{index}").into(), 1);
        }
        assert_eq!(state.activity.len(), 4096);
        assert!(!state.activity.contains_key(&"ses_changed".into()));
        assert!(state.changed(
            &ycoding_core::ycoding_schema::session::Id::new("ses_changed").unwrap(),
            0
        ));
        let read_at = state.clock;
        state.mark("ses_new".into(), 1);
        assert!(!state.changed(
            &ycoding_core::ycoding_schema::session::Id::new("ses_unrelated").unwrap(),
            read_at
        ));
    }
}

async fn read(
    core: &Core,
    id: &session::Id,
    limit: usize,
    previous: Option<(u64, &Arc<Inputs>)>,
) -> Result<Arc<Inputs>, Failure> {
    let delta = if let Some((at, inputs)) = previous {
        let state = core
            .captured
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !state.changed(id, at) {
            return Ok(inputs.clone());
        }
        (state.floor <= at).then(|| {
            let dirty = state
                .changes
                .range(at + 1..)
                .filter_map(|(_, (owner, seq))| (owner == id.as_lossless()).then_some(*seq))
                .collect::<BTreeSet<_>>();
            (inputs.clone(), dirty)
        })
    } else {
        None
    };
    let sessions = core.sessions.clone();
    let session_id = id.clone();
    let (position, inputs) = project(move || {
        tracing::debug!(session = %convert::readable(session_id.as_lossless()), "captured input page read");
        let projection = sessions
            .captured_attribution(
                &session_id,
                limit,
                delta.as_ref().map(|(inputs, dirty)| (&inputs.projection, dirty)),
            )
            .map_err(|error| match error {
                ycoding_core::ycoding_store::Error::Domain { kind: "captured_limit", .. } => {
                    target::error(10, "Captured change read exceeds byte budget")
                }
                _ => target::error(10, "Captured change inputs unavailable"),
            })?;
        let position = delta.as_ref().and(projection.position);
        if let Some((prior, _)) = delta
            && projection.same_inputs(&prior.projection)
        {
            return Ok((position, prior));
        }
        let items = projection.items().cloned().collect::<Vec<_>>();
        let mut children = items.iter()
            .flat_map(|input| input.content.iter().flatten())
            .filter_map(|tool| dispatch(tool).map(|value| value.child))
            .collect::<Vec<_>>();
        children.sort_unstable();
        children.dedup();
        let bytes = projection.bytes()
            + items.capacity() * size_of::<Arc<Input>>()
            + children.capacity() * size_of::<session::Id>()
            + children.iter().map(|id| id.as_lossless().heap_bytes()).sum::<usize>();
        Ok((position, Arc::new(Inputs { projection, items, children, bytes })))
    })
    .await?;
    if let Some(position) = position {
        core.captured.await_observed(position).await?;
    }
    Ok(inputs)
}

struct Dispatch {
    child: session::Id,
    boundary: Boundary,
}
enum Boundary {
    Launch,
    Send(LosslessString),
    Answer(Option<LosslessString>),
}

fn dispatch(tool: &Tool) -> Option<Dispatch> {
    let structured = tool.state.structured.as_ref()?;
    if tool.name.as_str() == Some("subagent") {
        return Some(Dispatch {
            child: session::Id::new(structured.session_id.clone()?).ok()?,
            boundary: Boundary::Launch,
        });
    }
    if tool.name.as_str() != Some("subagent_control")
        || tool.state.status.as_ref()?.as_str() != Some("completed")
    {
        return None;
    }
    let child = session::Id::new(structured.task.as_ref()?.session_id.clone()?).ok()?;
    let boundary = match structured.action.as_ref()?.as_str()? {
        "send" => Boundary::Send(tool.id.clone()?),
        "answer" => Boundary::Answer(
            tool.state
                .input
                .as_ref()
                .and_then(|input| input.question_id.clone()),
        ),
        _ => return None,
    };
    Some(Dispatch { child, boundary })
}

#[derive(Default)]
struct Boundaries<'a> {
    launch: Option<usize>,
    ids: BTreeMap<&'a LosslessString, usize>,
    answers: BTreeMap<&'a LosslessString, usize>,
    stops: BTreeSet<usize>,
    claimed: BTreeSet<usize>,
}

impl<'a> Boundaries<'a> {
    fn index(items: &'a [Arc<Input>]) -> Self {
        let mut result = Self::default();
        for (i, input) in items.iter().enumerate() {
            result.ids.insert(input.id.as_lossless(), i);
            if input.kind == InputType::User {
                result.launch.get_or_insert(i);
                result.stops.insert(i);
            }
            if input.kind == InputType::Synthetic
                && let Some(meta) = &input.metadata
                && meta.kind.as_ref().and_then(LosslessString::as_str) == Some("answer")
            {
                result.stops.insert(i);
                if let Some(question) = &meta.question_id {
                    result.answers.entry(question).or_insert(i);
                }
            }
        }
        result
    }
}

fn summarize(
    owner: &session::Id,
    parent: &[Arc<Input>],
    children: &BTreeMap<session::Id, Arc<Inputs>>,
    previous: Option<&Summary>,
    limit: usize,
) -> Result<Summary, Failure> {
    let mut units = Vec::<Vec<&Arc<Input>>>::new();
    for input in parent {
        if input.kind == InputType::User || units.is_empty() {
            units.push(Vec::new());
        }
        units
            .last_mut()
            .expect("captured unit initialized")
            .push(input);
    }
    let mut boundaries = children
        .iter()
        .map(|(id, inputs)| (id, Boundaries::index(&inputs.items)))
        .collect::<BTreeMap<_, _>>();
    let mut claims = vec![Vec::new(); units.len()];
    for (unit, inputs) in units.iter().enumerate() {
        for input in inputs
            .iter()
            .filter(|input| input.kind == InputType::Assistant)
        {
            for dispatch in input.content.iter().flatten().filter_map(dispatch) {
                let Some(child) = boundaries.get_mut(&dispatch.child) else {
                    continue;
                };
                let index = match dispatch.boundary {
                    Boundary::Launch => child.launch,
                    Boundary::Send(call) => child
                        .ids
                        .get(
                            orchestration::send_message_id(
                                &convert::readable(owner.as_lossless()),
                                &convert::readable(input.id.as_lossless()),
                                &convert::readable(&call),
                            )
                            .as_lossless(),
                        )
                        .copied(),
                    Boundary::Answer(Some(question)) => child.answers.get(&question).copied(),
                    Boundary::Answer(None) => None,
                };
                if let Some(index) = index
                    && child.claimed.insert(index)
                {
                    child.stops.insert(index);
                    claims[unit].push((dispatch.child, index));
                }
            }
        }
    }
    let mut summary = Summary {
        groups: Vec::new(),
        units: BTreeMap::new(),
        bytes: size_of::<Summary>(),
        digest: String::new(),
    };
    let mut digest = CursorDigest::new(&convert::readable(owner.as_lossless()));
    let mut common_prefix = true;
    for (messages, claims) in units.into_iter().zip(claims) {
        let Some(placement) = messages
            .iter()
            .rev()
            .find(|input| input.kind == InputType::Assistant)
        else {
            continue;
        };
        let key = placement.id.as_lossless().clone();
        let mut sources = messages
            .iter()
            .filter(|input| input.kind == InputType::Assistant && input.content.is_some())
            .map(|input| Arc::clone(input))
            .collect::<Vec<_>>();
        for (id, index) in claims {
            let child = &children[&id].items;
            let end = boundaries[&id]
                .stops
                .range(index + 1..)
                .next()
                .copied()
                .unwrap_or(child.len());
            sources.extend(
                child[index..end]
                    .iter()
                    .filter(|input| input.kind == InputType::Assistant && input.content.is_some())
                    .cloned(),
            );
        }
        let start = summary.groups.len();
        let reuse = previous.and_then(|prior| {
            let unit = prior.units.get(&key)?;
            (unit.sources.len() == sources.len()
                && unit
                    .sources
                    .iter()
                    .zip(&sources)
                    .all(|(left, right)| Arc::ptr_eq(left, right)))
            .then_some((prior, unit))
        });
        let bytes = if let Some((prior, unit)) = reuse {
            let groups = &prior.groups[unit.range.clone()];
            common_prefix &= unit.range.start == start;
            if common_prefix {
                digest = unit.prefix.clone();
            } else {
                for (offset, group) in groups.iter().enumerate() {
                    digest.push(
                        &stringify_json(&group_json(&group.wire)),
                        start + offset == 0,
                    );
                }
            }
            summary.groups.extend_from_slice(groups);
            unit.bytes
        } else {
            common_prefix = false;
            let mut bytes = 0;
            for mut group in grouped(&sources, &key)? {
                let mut text = stringify_json(&group_json(&group));
                let mut chars = text.encode_utf16().count();
                if chars > MAX_CHARS {
                    group.additions = 0;
                    group.deletions = 0;
                    group.files.items = vec![v5::ConnectorCapturedFile {
                        path: group.path.clone(),
                        diff: convert::text(""),
                        additions: 0,
                        deletions: 0,
                        status: group.status,
                        unavailable: Some(true),
                    }];
                    text = stringify_json(&group_json(&group));
                    chars = text.encode_utf16().count();
                }
                bytes += size_of::<Group>()
                    + prost::Message::encoded_len(&group) * 2
                    + group.files.items.capacity() * size_of::<v5::ConnectorCapturedFile>();
                digest.push(&text, summary.groups.is_empty());
                summary.groups.push(Arc::new(Group { wire: group, chars }));
            }
            bytes
        };
        summary.bytes += bytes
            + size_of::<Unit>()
            + key.heap_bytes()
            + sources.capacity() * size_of::<Arc<Input>>();
        if summary.bytes > limit {
            return Err(target::error(
                10,
                "Captured change read exceeds byte budget",
            ));
        }
        summary.units.insert(
            key,
            Unit {
                sources,
                range: start..summary.groups.len(),
                prefix: digest.clone(),
                bytes,
            },
        );
    }
    summary.digest = digest.finish();
    summary.bytes +=
        summary.digest.capacity() + summary.groups.capacity() * size_of::<Arc<Group>>();
    Ok(summary)
}

fn grouped(
    sources: &[Arc<Input>],
    placement: &LosslessString,
) -> Result<Vec<v5::ConnectorCapturedGroup>, Failure> {
    let mut groups = Vec::<v5::ConnectorCapturedGroup>::new();
    let mut by_path = BTreeMap::<LosslessString, usize>::new();
    for (path, patch) in patches(sources.iter().map(Arc::as_ref))? {
        if let Some(&position) = by_path.get(&path) {
            let group = &mut groups[position];
            group.additions += patch.additions;
            group.deletions += patch.deletions;
            if group.status != patch.status {
                group.status = 3;
            }
            group.files.items.push(patch);
            continue;
        }
        by_path.insert(path, groups.len());
        groups.push(v5::ConnectorCapturedGroup {
            placement_message_id: convert::wire(placement),
            path: patch.path.clone(),
            additions: patch.additions,
            deletions: patch.deletions,
            status: patch.status,
            files: v5::ConnectorCapturedGroupFiles { items: vec![patch] },
        });
    }
    Ok(groups)
}

type Patch = (LosslessString, v5::ConnectorCapturedFile);

fn patches<'a>(messages: impl Iterator<Item = &'a Input>) -> Result<Vec<Patch>, Failure> {
    let mut output = Vec::new();
    for tool in messages
        .filter(|message| message.kind == InputType::Assistant)
        .flat_map(|message| message.content.iter().flatten())
    {
        if !matches!(
            tool.name.as_str(),
            Some("edit" | "write" | "patch" | "apply_patch")
        ) || tool
            .state
            .status
            .as_ref()
            .is_none_or(|status| status.as_str() != Some("completed"))
        {
            continue;
        }
        for file in tool
            .state
            .structured
            .iter()
            .flat_map(|structured| structured.files.iter().flatten())
        {
            if let Some(file) = patch(file)? {
                output.push(file);
            }
        }
    }
    Ok(output)
}

fn unpatched(file: &File) -> Option<Patch> {
    let path = file.file.clone()?;
    let wire = v5::ConnectorCapturedFile {
        path: convert::wire(&path),
        diff: convert::text(""),
        additions: 0,
        deletions: 0,
        status: match file.status.as_ref().and_then(LosslessString::as_str) {
            Some("added" | "created") => 1,
            Some("deleted" | "removed") => 2,
            _ => 3,
        },
        unavailable: Some(true),
    };
    Some((path, wire))
}

fn patch(file: &File) -> Result<Option<Patch>, Failure> {
    if file.patch.code_units().next().is_none() {
        return Ok(unpatched(file));
    }
    let units = file.patch.code_units().collect::<Vec<_>>();
    let normalized = units
        .iter()
        .enumerate()
        .filter(|(index, unit)| **unit != 13 || units.get(index + 1) != Some(&10))
        .map(|(_, unit)| *unit)
        .collect::<Vec<_>>();
    let lines = normalized.split(|unit| *unit == 10).collect::<Vec<_>>();
    let mut old_path = None;
    let mut new_path = None;
    let mut expected = (0u64, 0u64);
    let mut consumed = (0u64, 0u64);
    let mut counts = (0u64, 0u64);
    let mut hunk = false;
    let mut found = false;
    let mut header = RegExp::new(
        &r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@"
            .encode_utf16()
            .collect::<Vec<_>>(),
        "",
    )
    .map_err(|_| target::error(15, "Patch matcher unavailable"))?;
    let starts =
        |line: &[u16], prefix: &str| line.starts_with(&prefix.encode_utf16().collect::<Vec<_>>());
    let path = |line: &[u16]| {
        line[4..]
            .split(|unit| *unit == 9)
            .next()
            .unwrap_or(&[])
            .to_vec()
    };
    for (index, line) in lines.iter().enumerate() {
        if starts(line, "--- ") && !hunk {
            old_path = Some(path(line));
            continue;
        }
        if starts(line, "+++ ") && !hunk {
            new_path = Some(path(line));
            continue;
        }
        if starts(line, "@@") {
            let Some(matched) = header
                .exec(
                    line,
                    &mut Budget {
                        remaining: Some(100_000),
                        cancelled: None,
                    },
                )
                .map_err(|_| target::error(15, "Patch matcher failed"))?
            else {
                return Ok(None);
            };
            if hunk && consumed != expected {
                return Ok(None);
            }
            let number = |position: usize| {
                matched
                    .captures
                    .get(position)
                    .and_then(|value| value.as_ref())
                    .map(|value| {
                        String::from_utf16_lossy(value)
                            .parse::<u64>()
                            .ok()
                            .filter(|value| *value <= 9_007_199_254_740_991)
                    })
                    .unwrap_or(Some(1))
            };
            if number(1).is_none() || number(3).is_none() {
                return Ok(None);
            }
            let (Some(old), Some(new)) = (number(2), number(4)) else {
                return Ok(None);
            };
            expected = (old, new);
            consumed = (0, 0);
            hunk = true;
            found = true;
            continue;
        }
        if hunk
            && consumed == expected
            && (starts(line, "diff --git ") || starts(line, "Index: ") || starts(line, "--- "))
        {
            hunk = false;
            if starts(line, "--- ") {
                old_path = Some(path(line));
            }
            continue;
        }
        if !hunk {
            continue;
        }
        if starts(line, "\\ No newline at end of file")
            || line.is_empty() && index == lines.len() - 1
        {
            continue;
        }
        match line.first() {
            Some(32) => {
                consumed.0 += 1;
                consumed.1 += 1;
            }
            Some(45) => {
                consumed.0 += 1;
                counts.1 += 1;
            }
            Some(43) => {
                consumed.1 += 1;
                counts.0 += 1;
            }
            _ => return Ok(None),
        }
    }
    if !found || hunk && consumed != expected {
        return Ok(None);
    }
    let dev_null = "/dev/null".encode_utf16().collect::<Vec<_>>();
    let status = if matches!(
        file.status.as_ref().and_then(LosslessString::as_str),
        Some("added" | "created")
    ) || old_path.as_ref() == Some(&dev_null)
    {
        1
    } else if matches!(
        file.status.as_ref().and_then(LosslessString::as_str),
        Some("deleted" | "removed")
    ) || new_path.as_ref() == Some(&dev_null)
    {
        2
    } else {
        3
    };
    let resolved = file.file.clone().unwrap_or_else(|| {
        let path = new_path
            .into_iter()
            .chain(old_path)
            .find(|path| !path.is_empty() && path != &dev_null)
            .unwrap_or_else(|| "unknown".encode_utf16().collect());
        LosslessString::from_utf16(
            if path.len() >= 2 && matches!(path[0], 97 | 98) && path[1] == 47 {
                path[2..].to_vec()
            } else {
                path
            },
        )
    });
    let wire = v5::ConnectorCapturedFile {
        diff: convert::wire(&file.patch),
        path: convert::wire(&resolved),
        additions: counts.0,
        deletions: counts.1,
        status,
        unavailable: None,
    };
    Ok(Some((resolved, wire)))
}

fn group_json(group: &v5::ConnectorCapturedGroup) -> JsonValue {
    let status = |value| match value {
        1 => "created",
        2 => "deleted",
        _ => "modified",
    };
    let scalar = |value: &v5::LosslessString| {
        let value = match value.encoding.as_ref().expect("constructed captured field") {
            v5::lossless_string::Encoding::Utf8(value) => LosslessString::from(value.as_str()),
            v5::lossless_string::Encoding::Utf16LeUnits(bytes) => {
                let (units, remainder) = bytes.as_chunks::<2>();
                assert!(remainder.is_empty(), "constructed captured field");
                LosslessString::from_utf16(units.iter().copied().map(u16::from_le_bytes).collect())
            }
        };
        JsonValue::String(value)
    };
    let files = group
        .files
        .items
        .iter()
        .map(|file| {
            let value = if file.unavailable == Some(true) {
                ObjectEncoder::new()
                    .field("path", &scalar(&file.path))
                    .field("diff", &scalar(&file.diff))
            } else {
                ObjectEncoder::new()
                    .field("diff", &scalar(&file.diff))
                    .field("path", &scalar(&file.path))
            };
            value
                .field("additions", &(file.additions as f64))
                .field("deletions", &(file.deletions as f64))
                .field("status", status(file.status))
                .optional("unavailable", &file.unavailable)
                .finish()
        })
        .collect::<Vec<_>>();
    ObjectEncoder::new()
        .field("placementMessageID", &scalar(&group.placement_message_id))
        .field("path", &scalar(&group.path))
        .field("additions", &(group.additions as f64))
        .field("deletions", &(group.deletions as f64))
        .field("status", status(group.status))
        .field("files", &JsonValue::Array(files))
        .finish()
}

fn encode(bytes: &[u8]) -> String {
    bytes
        .chunks(3)
        .flat_map(|chunk| {
            let value = (u32::from(chunk[0]) << 16)
                | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
                | u32::from(*chunk.get(2).unwrap_or(&0));
            (0..chunk.len() + 1)
                .map(move |index| ALPHABET[((value >> (18 - index * 6)) & 63) as usize] as char)
        })
        .collect()
}

fn decode_cursor(cursor: &str, digest: &str, total: usize) -> Result<usize, Failure> {
    let invalid = || target::error(1, "Captured change cursor is invalid or stale");
    if cursor.len() > 256 || cursor.len() % 4 == 1 {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    for chunk in cursor.as_bytes().chunks(4) {
        let mut value = 0u32;
        for ch in chunk {
            value = (value << 6)
                | ALPHABET
                    .iter()
                    .position(|candidate| candidate == ch)
                    .ok_or_else(invalid)? as u32;
        }
        value <<= (4 - chunk.len()) * 6;
        bytes.push((value >> 16) as u8);
        if chunk.len() > 2 {
            bytes.push((value >> 8) as u8);
        }
        if chunk.len() > 3 {
            bytes.push(value as u8);
        }
    }
    if encode(&bytes) != cursor {
        return Err(invalid());
    }
    let json =
        parse_json(std::str::from_utf8(&bytes).map_err(|_| invalid())?).map_err(|_| invalid())?;
    let path = JsonPath::default();
    let object = ObjectDecoder::new(&json, &path).map_err(|_| invalid())?;
    let offset = object.field::<f64>("offset").map_err(|_| invalid())?;
    let given = object
        .field::<LosslessString>("digest")
        .map_err(|_| invalid())?;
    if given.as_str() != Some(digest)
        || !offset.is_finite()
        || offset.fract() != 0.0
        || offset < 1.0
        || offset >= total as f64
    {
        return Err(invalid());
    }
    Ok(offset as usize)
}
