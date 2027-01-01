use super::{Appended, Assignment, MemoryCheck, lessons::Source, message_tokens, replay};
use crate::resources::recall::event::Transport;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};
use ycoding_ai::{
    llm,
    route::{ContextWindow, Handoff, HandoffCheck, Inclusion},
};
use ycoding_schema::LosslessString;
use ycoding_store::analytics::operations::{self, Metric, Outcome, recall::Context};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ContextCount {
    pub fresh: u32,
    pub replayed: u32,
    pub retained: u32,
    pub tokens: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ContextEvidence {
    pub recall: Option<bool>,
    pub harness: Option<bool>,
    pub memory: ContextCount,
    pub skills: ContextCount,
    pub lessons: ContextCount,
    pub notice: ContextCount,
    pub delegated: ContextCount,
    pub other: ContextCount,
    pub withheld: u32,
    pub dropped: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Memory,
    Skill,
    Lesson,
    Notice,
    Delegation,
    Other,
}

pub(crate) struct Part {
    kind: Kind,
    count: u32,
    tokens: usize,
    bytes: usize,
}

impl Part {
    fn one(kind: Kind, count: usize, tokens: usize) -> Self {
        Self {
            kind,
            count: count.max(1) as u32,
            tokens,
            bytes: 0,
        }
    }
}

pub(super) fn parts(sources: &[Value], delegated: bool, notice: bool) -> (usize, Vec<Part>) {
    let mut parts = Vec::new();
    let mut previous = 0;
    let mut reserved = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        if source["kind"] == "withheld" {
            let mut shown = source.clone();
            shown["kind"] = "lesson".into();
            reserved.push((index, shown));
            continue;
        }
        let cost = message_tokens(&replay::message(delegated, &sources[..=index]));
        let kind = if delegated {
            Kind::Delegation
        } else {
            match source["kind"].as_str() {
                Some("memory") if notice => Kind::Notice,
                Some("memory") => Kind::Memory,
                Some("skill") => Kind::Skill,
                Some("lesson") => Kind::Lesson,
                _ => Kind::Other,
            }
        };
        let count = source["matches"].as_array().map_or(1, Vec::len);
        let mut part = Part::one(kind, count, cost.saturating_sub(previous));
        if kind == Kind::Lesson {
            part.bytes = source["text"].as_str().map_or(0, str::len);
        }
        parts.push(part);
        previous = cost;
    }
    let admission = if reserved.is_empty() {
        previous
    } else {
        let mut shadow = sources.to_vec();
        for (index, value) in reserved {
            shadow[index] = value;
        }
        message_tokens(&replay::message(delegated, &shadow))
    };
    (admission, parts)
}

struct Slot {
    parts: Vec<Part>,
    assigned: Vec<Assignment>,
    memory_check: Option<Arc<MemoryCheck>>,
    replay: bool,
    admitted: bool,
    admission: usize,
}

impl Slot {
    fn tokens(&self) -> usize {
        self.parts.iter().map(|part| part.tokens).sum()
    }
    fn inclusion(&self, index: usize, window: &ContextWindow) -> Inclusion {
        if !self.admitted {
            return Inclusion::Dropped;
        }
        if self.parts.is_empty() && !self.assigned.is_empty() {
            return if window.complete() && window.admits_control() {
                Inclusion::Sent
            } else {
                Inclusion::Unknown
            };
        }
        window.slot(index)
    }
}

#[derive(Default)]
pub(crate) struct Plan {
    slots: Vec<Slot>,
    source: Option<Source>,
    dropped: u32,
}

impl Plan {
    pub fn new(source: Option<Source>) -> Self {
        Self {
            source,
            ..Self::default()
        }
    }

    pub fn source(&self) -> Option<&Source> {
        self.source.as_ref()
    }

    pub fn replayed(&self) -> bool {
        self.slots.iter().any(|slot| {
            slot.admitted
                && slot.replay
                && slot
                    .parts
                    .iter()
                    .any(|part| !matches!(part.kind, Kind::Other | Kind::Skill))
        })
    }

    pub fn dropped(&mut self, count: u32) {
        self.dropped = self.dropped.saturating_add(count);
    }

    pub fn message(&mut self, message: &mut llm::Message, kind: Kind, replay: bool) {
        let cost = message_tokens(message);
        message.context_slot = Some(self.slots.len());
        self.slots.push(Slot {
            parts: vec![Part::one(kind, 1, cost)],
            assigned: Vec::new(),
            memory_check: None,
            replay,
            admitted: kind != Kind::Skill,
            admission: cost,
        });
    }

    pub fn replay(&mut self, block: &mut replay::RestoredBlock) {
        block.message.context_slot = Some(self.slots.len());
        self.slots.push(Slot {
            parts: std::mem::take(&mut block.parts),
            assigned: std::mem::take(&mut block.assigned),
            memory_check: block.memory_check.take(),
            replay: true,
            admitted: false,
            admission: block.admission,
        });
    }

    pub fn appended(&mut self, request: &mut llm::Request, appended: &mut Appended, kind: Kind) {
        if !appended.injected && appended.assigned.is_empty() {
            return;
        }
        if appended.injected
            && let Some(message) = request.messages.last_mut()
        {
            message.context_slot = Some(self.slots.len());
            if appended.parts.is_empty() {
                let count = appended
                    .items
                    .iter()
                    .filter(|item| item.rejection.is_none())
                    .count();
                appended
                    .parts
                    .push(Part::one(kind, count, appended.context_tokens));
            }
        }
        self.slots.push(Slot {
            parts: std::mem::take(&mut appended.parts),
            assigned: std::mem::take(&mut appended.assigned),
            memory_check: appended.memory_check.take(),
            replay: false,
            admitted: true,
            admission: appended.context_tokens,
        });
    }

    pub(super) fn admission(&self, message: &llm::Message) -> usize {
        message
            .context_slot
            .and_then(|slot| self.slots.get(slot))
            .map_or_else(|| message_tokens(message), |entry| entry.admission)
    }

    pub(super) fn admit(&mut self, message: &llm::Message) -> bool {
        let Some(slot) = message
            .context_slot
            .and_then(|slot| self.slots.get_mut(slot))
        else {
            return true;
        };
        slot.admitted = true;
        !slot.parts.is_empty()
    }

    pub fn reserved_context(&self) -> i64 {
        self.slots
            .iter()
            .filter(|slot| slot.admitted && !slot.assigned.is_empty())
            .map(|slot| {
                let visible = slot.tokens();
                slot.admission
                    .saturating_sub(if visible == 0 { 8 } else { visible }) as i64
            })
            .sum()
    }

    pub fn seen(&self) -> BTreeSet<String> {
        self.slots
            .iter()
            .filter(|slot| slot.admitted)
            .flat_map(|slot| &slot.assigned)
            .map(|assignment| assignment.id.clone())
            .collect()
    }

    fn assignments(&self) -> Vec<Assignment> {
        let mut seen = BTreeSet::new();
        self.slots
            .iter()
            .filter(|slot| slot.admitted)
            .flat_map(|slot| &slot.assigned)
            .filter(|assignment| seen.insert(&assignment.trial))
            .cloned()
            .collect()
    }

    fn check(&self, request: &llm::Request) -> Option<HandoffCheck> {
        let memory_visible = request
            .tools
            .iter()
            .any(|tool| tool.name.as_str() == Some("memory"));
        let lessons = self.lesson_check(request, memory_visible);
        let checks: Vec<_> = self
            .slots
            .iter()
            .filter(|slot| slot.admitted)
            .filter_map(|slot| slot.memory_check.clone())
            .collect();
        if checks.is_empty() {
            return lessons;
        }
        let checks: Arc<[_]> = checks.into();
        let authorized = memory_visible
            && request.caller.as_ref().is_none_or(|caller| {
                checks.iter().all(|check| {
                    check.session.as_lossless() == &caller.session_id && check.agent == caller.agent
                })
            });
        Some(Arc::new(move || {
            let checks = checks.clone();
            let lessons = lessons.clone();
            Box::pin(async move {
                if !authorized {
                    return false;
                }
                if let Some(check) = lessons
                    && !check().await
                {
                    return false;
                }
                MemoryCheck::current(checks).await
            })
        }))
    }

    fn lesson_check(&self, request: &llm::Request, memory_visible: bool) -> Option<HandoffCheck> {
        let assigned = self.assignments();
        if assigned.is_empty() {
            return None;
        }
        let source = self.source.clone();
        let tool_free =
            request.tools.is_empty() && request.tool_choice == Some(llm::ToolChoice::None);
        let assigned = Arc::new(assigned);
        Some(Arc::new(move || {
            let source = source.clone();
            let assigned = assigned.clone();
            Box::pin(async move {
                let Some(source) = source else {
                    return false;
                };
                let available = if source.access.inspected() {
                    tool_free
                } else {
                    memory_visible
                };
                if !available || !source.access.current().await {
                    return false;
                }
                for item in assigned.iter() {
                    let Some((_, current)) = source
                        .restore(&item.id, &item.revision, item.withheld)
                        .await
                    else {
                        return false;
                    };
                    if &current != item {
                        return false;
                    }
                }
                source.access.current().await
            })
        }))
    }

    pub fn effective(&self, window: &ContextWindow) -> ContextEvidence {
        let mut evidence = ContextEvidence {
            recall: window.complete().then_some(false),
            harness: window.complete().then_some(false),
            dropped: self.dropped,
            ..ContextEvidence::default()
        };
        for (index, slot) in self.slots.iter().enumerate() {
            let inclusion = slot.inclusion(index, window);
            evidence.withheld += slot.assigned.iter().filter(|a| a.withheld).count() as u32;
            for part in &slot.parts {
                if inclusion == Inclusion::Dropped {
                    evidence.dropped = evidence.dropped.saturating_add(part.count);
                    continue;
                }
                let axis = match part.kind {
                    Kind::Lesson => Some(&mut evidence.harness),
                    Kind::Other => None,
                    _ => Some(&mut evidence.recall),
                };
                if let Some(axis) = axis
                    && *axis != Some(true)
                {
                    *axis = (inclusion != Inclusion::Unknown).then_some(true);
                }
                if inclusion == Inclusion::Unknown {
                    continue;
                }
                let total = match part.kind {
                    Kind::Memory => &mut evidence.memory,
                    Kind::Lesson => &mut evidence.lessons,
                    Kind::Skill => &mut evidence.skills,
                    Kind::Notice => &mut evidence.notice,
                    Kind::Delegation => &mut evidence.delegated,
                    Kind::Other => &mut evidence.other,
                };
                let count = if inclusion == Inclusion::Retained {
                    &mut total.retained
                } else if slot.replay {
                    &mut total.replayed
                } else {
                    &mut total.fresh
                };
                *count = count.saturating_add(part.count);
                if inclusion == Inclusion::Sent {
                    total.tokens = total.tokens.saturating_add(part.tokens as u32);
                }
            }
        }
        evidence
    }

    fn record(&self, window: &ContextWindow) {
        let mut bytes = 0;
        let mut counters = [0usize; 7];
        for (index, slot) in self.slots.iter().enumerate() {
            if slot.inclusion(index, window) != Inclusion::Sent {
                continue;
            }
            for part in &slot.parts {
                bytes += part.bytes;
                let metric = match part.kind {
                    Kind::Lesson => Context::Harness,
                    Kind::Other => Context::Other,
                    Kind::Notice => Context::Notice,
                    Kind::Delegation => Context::Delegated,
                    Kind::Skill => Context::AutomaticSkill,
                    Kind::Memory if slot.replay => Context::Replay,
                    Kind::Memory => Context::FreshMemory,
                };
                counters[metric as usize - 1] += part.tokens;
            }
        }
        for metric in [
            Context::AutomaticSkill,
            Context::Replay,
            Context::Delegated,
            Context::FreshMemory,
            Context::Harness,
            Context::Notice,
            Context::Other,
        ] {
            metric.record(counters[metric as usize - 1]);
        }
        if bytes > 0 {
            operations::record(Metric::HarnessGuidanceBytes, bytes as u64, Outcome::Ok);
        }
    }

    async fn transition(&self, assigned: &[Assignment], attempt: &str, state: Transport) -> bool {
        if let Some(source) = &self.source
            && !assigned.is_empty()
        {
            return source.lessons.transition(assigned, attempt, state).await;
        }
        false
    }

    pub async fn unsent(&self, state: Transport) {
        let assigned = self.assignments();
        if assigned.is_empty() {
            return;
        }
        if let Ok(key) = crate::session::projector::random_event_id()
            && let Some(id) = key.as_lossless().as_str()
        {
            self.transition(&assigned, id, state).await;
        }
    }
}

#[derive(Default)]
pub(crate) struct Exposure {
    pub plan: Plan,
    current: Mutex<Option<Handoff>>,
    evidence: Mutex<ContextEvidence>,
}

impl Exposure {
    pub fn new(plan: Plan) -> Self {
        Self {
            plan,
            ..Self::default()
        }
    }

    pub fn begin(&self, request: &llm::Request, verified: bool) -> Handoff {
        let handoff = Handoff::new(verified, self.plan.check(request));
        *self.current.lock().unwrap_or_else(|e| e.into_inner()) = Some(handoff.clone());
        handoff
    }

    pub fn evidence(&self) -> ContextEvidence {
        *self.evidence.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub async fn settle(
        &self,
        request: &LosslessString,
        first: u32,
        unsent: Transport,
    ) -> Option<u32> {
        let trace = self
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        let state = trace.state();
        if state.sends == 0 {
            self.plan.unsent(unsent).await;
            self.current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            return Some(0);
        }
        let mut assigned = Vec::new();
        let mut omitted = Vec::new();
        let mut unknown = Vec::new();
        for (index, slot) in self.plan.slots.iter().enumerate() {
            if slot.assigned.is_empty() || !slot.admitted {
                continue;
            }
            let batch = match slot.inclusion(index, &state.context) {
                Inclusion::Sent | Inclusion::Retained => &mut assigned,
                Inclusion::Dropped => &mut omitted,
                Inclusion::Unknown => &mut unknown,
            };
            batch.extend(slot.assigned.iter().cloned());
        }
        if let Some(id) = request.as_str()
            && !(assigned.is_empty() && omitted.is_empty() && unknown.is_empty())
        {
            for offset in 0..state.sends {
                let number = first + offset;
                let key = format!("{id}:{number}");
                if number > 1 {
                    self.plan
                        .transition(&assigned, &key, Transport::Retried)
                        .await;
                }
                self.plan
                    .transition(&omitted, &key, Transport::Rejected)
                    .await;
                if self
                    .plan
                    .transition(&unknown, &key, Transport::Dispatched)
                    .await
                {
                    self.plan
                        .transition(&unknown, &key, Transport::Ambiguous)
                        .await;
                }
                if self
                    .plan
                    .transition(&assigned, &key, Transport::Dispatched)
                    .await
                {
                    let outcome = if offset + 1 < state.sends || state.rejected {
                        Transport::Rejected
                    } else if state.confirmed {
                        Transport::Confirmed
                    } else {
                        Transport::Ambiguous
                    };
                    self.plan.transition(&assigned, &key, outcome).await;
                }
            }
        }
        self.current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let evidence = if state.confirmed {
            self.plan.record(&state.context);
            self.plan.effective(&state.context)
        } else {
            self.plan.effective(&ContextWindow::default())
        };
        *self.evidence.lock().unwrap_or_else(|e| e.into_inner()) = evidence;
        Some(state.sends)
    }
}
