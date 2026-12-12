mod elicitation;
mod native;
mod settlement;

use crate::{Fault, Runtime, projection::Projection};
use native::{Candidate, Inventory, Kind, Owner};
use serde_json::{Value, json};
use settlement::Settlements;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU64, Ordering},
};
use ycoding_client::Scope;

static REQUEST_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub struct Decisions {
    threads: BTreeMap<String, Thread>,
    settlements: Settlements,
}

struct Thread {
    owner: Owner,
    requests: BTreeMap<String, Request>,
    live_input: bool,
}

struct Request {
    candidate: Candidate,
    state: RequestState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestState {
    Pending,
    Dispatched,
    ClosedAfterDispatch,
    Resolved,
    Settled,
}

impl Decisions {
    pub fn observe_settlement(&mut self, event: &Value) -> Result<Vec<Value>, Fault> {
        self.settlements
            .record(settlement::targets(event).map(|target| {
                let scope = self
                    .threads
                    .values()
                    .flat_map(|thread| thread.requests.values())
                    .find(|request| request.candidate.target() == target)
                    .and_then(|request| request.candidate.inventory_scope());
                (target, scope)
            }))?;
        self.observe_replay_settlement(event)
    }

    pub fn observe_replay_settlement(&mut self, event: &Value) -> Result<Vec<Value>, Fault> {
        let mut frames = Vec::new();
        for target in settlement::targets(event) {
            for (thread_id, thread) in &mut self.threads {
                for (id, request) in thread
                    .requests
                    .iter_mut()
                    .filter(|(_, request)| request.candidate.target() == target)
                {
                    if request.visible() {
                        frames.push(resolved(thread_id, id));
                    }
                    request.state = RequestState::Settled;
                }
            }
        }
        Ok(frames)
    }

    pub async fn refresh(
        &mut self,
        runtime: &impl Runtime,
        projection: &Projection,
        thread_id: &str,
        session_id: &str,
    ) -> Result<Vec<Value>, Fault> {
        if thread_id.is_empty() || session_id.is_empty() {
            return Err(Fault::invalid("Thread and Session identities are required"));
        }
        let previous = self.threads.get(thread_id).map(|thread| &thread.owner);
        if previous.is_some_and(|owner| owner.id != session_id) {
            return Err(Fault::invalid("Thread is already bound to another Session"));
        }
        let (owner, inventory) =
            native::pending(runtime, projection, thread_id, session_id, previous).await?;
        self.settlements.confirm_absences(session_id, &inventory);
        self.threads
            .entry(thread_id.into())
            .or_insert_with(|| Thread {
                owner,
                requests: BTreeMap::new(),
                live_input: false,
            })
            .reconcile(thread_id, inventory, &self.settlements)
    }

    pub async fn reply(
        &mut self,
        runtime: &impl Runtime,
        projection: &Projection,
        id: &Value,
        response: &Value,
    ) -> Result<Vec<Value>, Fault> {
        let invalid = || Fault::invalid("No pending server request matches this response");
        let key = id.as_str().ok_or_else(invalid)?;
        if response.get("id") != Some(id) || response.get("method").is_some() {
            return Err(invalid());
        }
        let (thread_id, thread) = self
            .threads
            .iter_mut()
            .find(|(_, thread)| {
                thread
                    .requests
                    .get(key)
                    .is_some_and(|request| request.state == RequestState::Pending)
            })
            .ok_or_else(invalid)?;
        let request = thread.requests.get_mut(key).ok_or_else(invalid)?;
        let Some(call) = request.candidate.decode(&thread.owner.id, response)? else {
            request.state = RequestState::Resolved;
            return Ok(vec![resolved(thread_id, key)]);
        };
        let (_, current) = native::pending(
            runtime,
            projection,
            thread_id,
            &thread.owner.id,
            Some(&thread.owner),
        )
        .await?;
        self.settlements
            .confirm_absences(&thread.owner.id, &current);
        if !current.candidates.contains(&request.candidate) {
            return thread.reconcile(thread_id, current, &self.settlements);
        }
        request.state = RequestState::Dispatched;
        match runtime.call(call.operation, call.scope, call.body).await {
            Ok(_) => {
                request.state = RequestState::Resolved;
                Ok(vec![resolved(thread_id, key)])
            }
            Err(error) => {
                if error.code == -32602 {
                    request.state = RequestState::Pending;
                }
                Err(error)
            }
        }
    }

    pub(crate) fn has_live_input(&self, thread_id: &str) -> bool {
        self.threads
            .get(thread_id)
            .is_some_and(|thread| thread.live_input)
    }

    pub fn close(&mut self, thread_id: &str) {
        if let Some(thread) = self.threads.get_mut(thread_id) {
            thread.requests.retain(|_, request| match request.state {
                RequestState::Dispatched | RequestState::ClosedAfterDispatch => {
                    request.state = RequestState::ClosedAfterDispatch;
                    true
                }
                _ => false,
            });
            if thread.requests.is_empty() {
                self.threads.remove(thread_id);
            }
        }
    }

    pub async fn artifact(
        runtime: &impl Runtime,
        method: &str,
        session_id: &str,
        params: &Value,
    ) -> Result<Value, Fault> {
        if method != "ycoding/artifact/read" {
            return Err(Fault::unsupported(
                "This method does not read YCoding Session attachments",
            ));
        }
        let invalid =
            || Fault::invalid("Expected threadId and a lowercase SHA-256 attachment digest");
        let fields = params
            .as_object()
            .filter(|fields| fields.len() == 2)
            .ok_or_else(invalid)?;
        if session_id.is_empty() || text(params, "threadId").is_none() {
            return Err(invalid());
        }
        let digest = fields
            .get("digest")
            .and_then(Value::as_str)
            .filter(|digest| {
                digest.len() == 64
                    && digest
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
            .ok_or_else(invalid)?;
        let mut asset = runtime
            .call(
                "session.attachment.read",
                Scope::Session(session_id.into()),
                json!({"params":{"sessionID":session_id,"digest":digest}}),
            )
            .await?;
        let invalid = || Fault::internal("Native attachment returned invalid metadata or bytes");
        let bytes = asset["bytes"].take();
        let mime = text(&asset["metadata"], "mime").ok_or_else(invalid)?;
        let data = bytes.as_array().ok_or_else(invalid)?;
        if asset["metadata"]["bytes"].as_u64() != Some(data.len() as u64)
            || data
                .iter()
                .any(|byte| !byte.as_u64().is_some_and(|value| value <= 255))
        {
            return Err(invalid());
        }
        Ok(Value::Object(
            [
                ("digest".into(), json!(digest)),
                ("mime".into(), json!(mime)),
                ("bytes".into(), bytes),
            ]
            .into_iter()
            .collect(),
        ))
    }
}

impl Request {
    fn visible(&self) -> bool {
        matches!(self.state, RequestState::Pending | RequestState::Dispatched)
    }

    fn blocks_reissue(&self) -> bool {
        matches!(
            self.state,
            RequestState::Dispatched | RequestState::ClosedAfterDispatch | RequestState::Settled
        )
    }
}

impl Thread {
    fn reconcile(
        &mut self,
        thread: &str,
        inventory: Inventory,
        settlements: &Settlements,
    ) -> Result<Vec<Value>, Fault> {
        let available = || {
            inventory
                .candidates
                .iter()
                .filter(|candidate| !settlements.contains(candidate.target()))
        };
        self.live_input =
            available().any(|candidate| matches!(candidate.kind, Kind::Question | Kind::Child));
        let mut frames = Vec::new();
        self.requests.retain(|id, request| {
            if request.blocks_reissue() {
                if request.state == RequestState::Dispatched
                    && !available().any(|candidate| {
                        candidate.same_target(&request.candidate) && candidate.delivery.is_some()
                    })
                {
                    frames.push(resolved(thread, id));
                    request.state = RequestState::ClosedAfterDispatch;
                }
                return !inventory.confirms_absence(
                    &self.owner.id,
                    request.candidate.target(),
                    request.candidate.inventory_scope(),
                );
            }
            let keep = available().any(|candidate| *candidate == request.candidate);
            if !keep && request.visible() {
                frames.push(resolved(thread, id));
            }
            keep
        });
        for candidate in inventory.candidates {
            if settlements.contains(candidate.target())
                || candidate.delivery.is_none()
                || self.requests.values().any(|request| {
                    request.candidate == candidate
                        || (request.blocks_reissue() && request.candidate.same_target(&candidate))
                })
            {
                continue;
            }
            let id = REQUEST_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .map_err(|_| Fault::internal("Server request IDs exhausted"))?;
            let id = format!("ycoding-elicitation-{id}");
            frames.push(candidate.frame(thread, &id)?);
            self.requests.insert(
                id,
                Request {
                    candidate,
                    state: RequestState::Pending,
                },
            );
        }
        Ok(frames)
    }
}

fn resolved(thread: &str, id: &str) -> Value {
    json!({"method":"serverRequest/resolved","params":{"threadId":thread,"requestId":id}})
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|text| !text.is_empty())
}
