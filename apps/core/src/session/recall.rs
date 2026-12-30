use super::{compaction_gate, context_pressure, prompt_cache::sha256, shared_context};
use crate::{
    resources::{
        decision::{
            engine::DecisionEngine,
            workflows::{
                self, RecallAssessmentInput, RecallCandidate, assess_recall_candidates,
                within_ranking_limit,
            },
        },
        memory::{self, Scope},
        recall::event::{Delivery, Event, Hit, Lesson, Lessons, PER_EVENT, Reason},
    },
    tools::{
        code_mode::Cancellation,
        policy::{Effect, permissions::Permissions},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use ycoding_ai::llm;
use ycoding_schema::{DomainDecode, LosslessString, recall, session, session_message};
use ycoding_store::analytics::operations::{self, Metric, Outcome, recall::Opportunity};

pub(crate) mod replay;

pub const AUTOMATIC_TOKEN_LIMIT: usize = 2048;
pub const MEMORY_TOKEN_LIMIT: usize = 768;
const COMBINED_CAP: usize = AUTOMATIC_TOKEN_LIMIT + MEMORY_TOKEN_LIMIT;
const EXPANDED_SHARE: usize = 2 * MEMORY_TOKEN_LIMIT;
const MAX_CANDIDATES: usize = 24;
const RANKING_EXCERPT: usize = 600;

pub fn message_tokens(message: &llm::Message) -> usize {
    context_pressure::message_tokens(message) as usize + 8
}

#[derive(Default)]
pub(super) struct ContextTokens {
    pub automatic_skill: usize,
    pub replay: usize,
    pub delegated: usize,
    pub fresh_memory: usize,
}

fn available(request: &llm::Request, limit: i64, cap: usize) -> usize {
    limit
        .saturating_sub(compaction_gate::estimated_provider_input_tokens(request))
        .max(0)
        .min(cap as i64) as usize
}

impl ContextTokens {
    pub(super) fn memory_budget(
        &self,
        request: &llm::Request,
        limit: i64,
        ordinary: usize,
    ) -> usize {
        if limit == i64::MAX || ordinary < MEMORY_TOKEN_LIMIT {
            return ordinary;
        }
        let room = COMBINED_CAP.saturating_sub(
            self.automatic_skill + self.replay + self.delegated + self.fresh_memory,
        );
        available(request, limit, room.min(EXPANDED_SHARE))
    }

    pub fn record(self) {
        use operations::recall::Context as MetricContext;

        MetricContext::AutomaticSkill.record(self.automatic_skill);
        MetricContext::Replay.record(self.replay);
        MetricContext::Delegated.record(self.delegated);
        MetricContext::FreshMemory.record(self.fresh_memory);
    }
}

pub(super) fn fit_automatic(
    request: &mut llm::Request,
    automatic_skills: &BTreeSet<LosslessString>,
    replayed: &mut BTreeMap<usize, Vec<(String, String)>>,
    input_limit: i64,
) -> (usize, BTreeSet<LosslessString>, ContextTokens) {
    let mut omitted = BTreeSet::new();
    let mut tokens = ContextTokens::default();
    if automatic_skills.is_empty() && replayed.is_empty() {
        return (
            available(request, input_limit, MEMORY_TOKEN_LIMIT),
            omitted,
            tokens,
        );
    }
    let last_response = request
        .messages
        .iter()
        .rposition(|message| message.role == llm::Role::Assistant);
    let mut optional = Vec::new();
    for (index, message) in std::mem::take(&mut request.messages)
        .into_iter()
        .enumerate()
    {
        if replayed.contains_key(&index)
            || message
                .id
                .as_ref()
                .is_some_and(|id| automatic_skills.contains(id))
        {
            optional.push((index, message));
        } else {
            request.messages.push(message);
        }
    }
    let headroom =
        input_limit.saturating_sub(compaction_gate::estimated_provider_input_tokens(request));
    let mut headroom = headroom.max(0) as usize;
    let (mut memory, mut shared) = (0, 0);
    // Merge in original order without cloning mandatory messages and their attachments.
    let mut mandatory = std::mem::take(&mut request.messages).into_iter();
    let mut index = 0;
    for (position, message) in optional {
        request
            .messages
            .extend(mandatory.by_ref().take(position - index));
        index = position + 1;
        let recalled = replayed.contains_key(&position);
        let sent = last_response.is_some_and(|index| position < index);
        let cost = message_tokens(&message);
        let own = recalled && cost <= MEMORY_TOKEN_LIMIT.saturating_sub(memory);
        let admission = if sent { cost.saturating_sub(8) } else { cost };
        if admission > headroom
            || !own && cost > AUTOMATIC_TOKEN_LIMIT.saturating_sub(memory + shared)
        {
            if replayed.remove(&position).is_none() {
                omitted.insert(message.id.expect("automatic skill message has an id"));
            }
        } else {
            headroom = headroom.saturating_sub(cost);
            if recalled {
                tokens.replay += cost;
            } else {
                tokens.automatic_skill += cost;
            }
            if own {
                memory += cost;
            } else {
                shared += cost;
            }
            request.messages.push(message);
        }
    }
    request.messages.extend(mandatory);
    let remaining = MEMORY_TOKEN_LIMIT.saturating_sub(memory).min(headroom);
    (remaining, omitted, tokens)
}

pub struct Appended {
    pub injected: bool,
    pub items: Vec<ycoding_schema::recall::Item>,
    pub abstention: Option<recall::Abstention>,
    pub(super) opportunity: Option<Opportunity>,
    pub(super) context_tokens: usize,
    pub(super) budget: Option<usize>,
    pub(super) searched: Option<String>,
    selection: Option<replay::Block>,
}

impl Appended {
    pub(super) fn none() -> Self {
        Self {
            injected: false,
            items: Vec::new(),
            abstention: None,
            opportunity: None,
            context_tokens: 0,
            budget: None,
            searched: None,
            selection: None,
        }
    }

    fn skipped(opportunity: Opportunity) -> Self {
        let abstention = match opportunity {
            Opportunity::NoMatch => Some(recall::Abstention::NoMatch),
            Opportunity::BelowThreshold => Some(recall::Abstention::BelowThreshold),
            Opportunity::OutOfBudget => Some(recall::Abstention::OutOfBudget),
            _ => None,
        };
        Self {
            opportunity: Some(opportunity),
            abstention,
            ..Self::none()
        }
    }
}

#[derive(Clone, Copy)]
pub struct Window {
    pub input_limit: i64,
    pub automatic_budget: usize,
}

pub struct Step<'a> {
    pub events: &'a [Event],
    pub budget: usize,
    pub delivered: Vec<(String, String)>,
    pub lessons: Option<&'a dyn Lessons>,
    pub shown: BTreeSet<String>,
}

pub struct Again<'a> {
    pub text: String,
    pub history: &'a [session_message::Info],
    pub window: Window,
    pub delivered: &'a [(String, String)],
    pub searched: &'a BTreeSet<String>,
}

struct Query<'a> {
    text: String,
    local: Option<String>,
    window: Window,
    delivered: &'a [(String, String)],
    searched: Option<&'a BTreeSet<String>>,
}

pub struct Context {
    pub memory: Arc<memory::Service>,
    pub permissions: Permissions,
    pub ranking: Option<DecisionEngine>,
}

pub struct Delegation<'a> {
    pub store: &'a super::store::Service,
    pub child: &'a session::Info,
    pub agent: &'a LosslessString,
    pub resolver: Option<&'a dyn super::skill::Resolver>,
    pub local_skills: &'a BTreeSet<ycoding_schema::skill::Id>,
    pub configuration: Option<&'a crate::resources::config::Configuration>,
    pub input_limit: i64,
    pub automatic_budget: usize,
    pub memory_budget: usize,
}

fn same_location(store: &super::store::Service, child: &session::Info) -> bool {
    let (Some(parent), Ok(index)) = (&child.parent_id, store.index_snapshot()) else {
        return false;
    };
    let Some(owner) = index.get(parent.as_lossless()) else {
        return false;
    };
    parent != &child.id
        && child.scope == session::Scope::Bound
        && owner.info.scope == child.scope
        && owner.info.time.archived.is_none()
        && owner.info.location == child.location
        && owner.info.project_id == child.project_id
        && index.get(child.id.as_lossless()).is_some_and(|current| {
            current.info.scope == child.scope
                && current.info.time.archived.is_none()
                && current.info.parent_id == child.parent_id
                && current.info.location == child.location
                && current.info.project_id == child.project_id
        })
}

fn latest_events(
    snapshot: &ycoding_store::Snapshot,
    parent: &LosslessString,
    kind: &str,
    limit: usize,
) -> Result<Vec<ycoding_store::IndexEntry<ycoding_store::session::Event>>, ycoding_store::Error> {
    use std::ops::Bound;
    use ycoding_store::{IndexOrder, IndexQuery, KeyPart, session::EventTable, tuple_key};

    let prefix = tuple_key(&[KeyPart::String(parent), KeyPart::String(&kind.into())]);
    snapshot.index_range::<EventTable>(
        "event_aggregate_type_seq_idx",
        IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: Some(&prefix),
            order: IndexOrder::Descending,
            after: None,
            limit,
        },
    )
}

fn parent_move(
    snapshot: &ycoding_store::Snapshot,
    parent: &LosslessString,
) -> Result<Option<i64>, ycoding_store::Error> {
    Ok(latest_events(snapshot, parent, "session.moved.1", 1)?
        .first()
        .map(|row| row.record.seq))
}

async fn parent_references(
    store: &super::store::Service,
    parent: &session::Id,
) -> Result<(Option<i64>, Vec<recall::Item>), ycoding_store::Error> {
    let client = store.client.clone();
    let parent = parent.clone();
    super::read_pipeline::read_rows(move || {
        let snapshot = client.snapshot()?;
        let parent = parent.as_lossless();
        let moved = parent_move(&snapshot, parent)?;
        let mut seen = BTreeSet::new();
        let mut selected = Vec::new();
        for row in latest_events(&snapshot, parent, "session.recall.recorded.1", 16)? {
            if moved.is_some_and(|seq| row.record.seq <= seq) {
                break;
            }
            let event = super::projector::decode(&row.record)?;
            if !matches!(event.0.data.0.get(&"sessionID".into()), Some(ycoding_schema::JsonValue::String(id)) if id == parent) {
                continue;
            }
            let Some(value) = event.0.data.0.get(&"items".into()) else {
                continue;
            };
            for item in recall::Items::decode(value).map_err(super::projector::record_error)?.0 {
                if matches!(item.stage, recall::Stage::Injected | recall::Stage::Restored)
                    && seen.insert((item.kind, item.id.clone()))
                {
                    selected.push(item);
                    if selected.len() == 64 {
                        return Ok((moved, selected));
                    }
                }
            }
        }
        Ok((moved, selected))
    }).await
}

async fn repository_state(
    memory: Arc<memory::Service>,
    child: &session::Info,
) -> Option<memory::State> {
    let location = child.location.directory.as_lossless().clone();
    crate::exec::spawn_blocking(move || {
        let state = memory.status(Scope::Repository).ok()?;
        let directory = std::fs::canonicalize(location.as_str()?).ok()?;
        (state.enabled
            && state.directory == directory
            && directory.starts_with(&state.repository.as_ref()?.directory))
        .then_some(state)
    })
    .await
    .ok()
    .flatten()
}

fn ambiguous(task: &str) -> bool {
    let text = task.trim().trim_end_matches(['.', '!', '?']).to_lowercase();
    let words = text.split_whitespace().count();
    words <= 12
        && text.len() <= 256
        && !text.contains(['/', '\\', '_', ':', ';', '`'])
        && (matches!(
            text.as_str(),
            "continue"
                | "go on"
                | "go ahead"
                | "try again"
                | "keep going"
                | "same issue"
                | "same problem"
                | "ทำต่อ"
                | "ต่อเลย"
                | "ลองอีกครั้ง"
                | "ยังเหมือนเดิม"
        ) || text.starts_with("still ")
            || text.starts_with("it still "))
}

fn follow_up(history: &[session_message::Info], query: &str) -> Option<String> {
    if query.len() > 1024 {
        return None;
    }
    let lower = query.trim().to_lowercase();
    if ["not ", "ignore ", "revert ", "wrong ", "ไม่ใช่"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        crate::observability::retrieval::Work::Correction.record(1);
        return Some(
            query
                .split_once([';', ',', '\n'])
                .map(|(_, tail)| tail.trim().to_owned())
                .unwrap_or_default(),
        );
    }
    if !ambiguous(query) {
        return None;
    }
    let mut users = 0;
    for item in history.iter().rev().take(12) {
        match item {
            session_message::Info::User(user) => {
                users += 1;
                if users == 1 {
                    if shared_context::task_text(&user.text, user.metadata.as_ref()).as_str()
                        != Some(query)
                    {
                        break;
                    }
                    continue;
                }
                if users > 3 || user.text.len() > 4096 {
                    break;
                }
                let Ok(task) =
                    shared_context::task_text(&user.text, user.metadata.as_ref()).to_utf8()
                else {
                    break;
                };
                if ambiguous(&task) {
                    continue;
                }
                let trimmed = task.trim();
                if trimmed.is_empty()
                    || trimmed.contains("<shared-context>")
                    || ["not ", "revert ", "ignore ", "ไม่ใช่"]
                        .iter()
                        .any(|prefix| trimmed.to_lowercase().starts_with(prefix))
                {
                    break;
                }
                let bounded = trimmed
                    .split_whitespace()
                    .take(32)
                    .collect::<Vec<_>>()
                    .join(" ");
                return Some(bounded.chars().take(256).collect());
            }
            session_message::Info::AgentSelected(_) | session_message::Info::Compaction(_) => break,
            _ => {}
        }
    }
    Some(String::new())
}

impl Context {
    fn allowed(
        &self,
        session: &session::Id,
        agent: &LosslessString,
        action: &str,
        resource: &LosslessString,
    ) -> bool {
        matches!(
            self.permissions
                .evaluate_effective(session, Some(agent), &action.into(), resource),
            Ok(Effect::Allow)
        )
    }

    async fn rank(
        &self,
        session: &session::Id,
        query: String,
        searched: &str,
        budget: usize,
        gathered: (
            Vec<serde_json::Value>,
            Vec<(usize, ycoding_schema::recall::Item)>,
        ),
    ) -> (
        Vec<serde_json::Value>,
        Vec<(usize, ycoding_schema::recall::Item)>,
    ) {
        let (groups, mut items) = gathered;
        let Some(engine) = &self.ranking else {
            return (groups, items);
        };
        if groups.len() < 2
            || items
                .iter()
                .filter(|(_, item)| item.rejection.is_none())
                .all(|(_, item)| item.method == recall::Method::Exact)
            || (groups.len() <= 5 && message_tokens(&replay::message(false, &groups)) <= budget)
        {
            return (groups, items);
        }
        let candidates = groups
            .iter()
            .enumerate()
            .map(|(index, group)| ranked_candidate(index, group, &items))
            .collect();
        let mut order = ranking(
            engine,
            session,
            RecallAssessmentInput {
                workflow: workflows::RECALL,
                query,
                candidates,
                token_budget: budget,
                max_items: groups.len().min(5),
                invocation_key: Some(format!("recall:{searched}")),
            },
        )
        .await;
        if order.is_empty()
            || order.len() > groups.len()
            || order.iter().any(|index| *index >= groups.len())
            || order.iter().copied().collect::<BTreeSet<_>>().len() != order.len()
        {
            return (groups, items);
        }
        let clear = |group: usize| {
            items.iter().any(|(index, item)| {
                *index == group && item.method == recall::Method::Exact && item.rejection.is_none()
            })
        };
        let mut protected = (0..groups.len()).filter(|i| clear(*i)).collect::<Vec<_>>();
        order.retain(|i| !clear(*i));
        protected.extend(order);
        let mut order = protected;
        for index in 0..groups.len() {
            if !order.contains(&index) {
                order.push(index);
            }
        }
        for (group, _) in &mut items {
            if let Some(position) = order.iter().position(|index| index == group) {
                *group = position;
            }
        }
        items.sort_by_key(|(position, _)| *position);
        let mut groups = groups.into_iter().map(Some).collect::<Vec<_>>();
        let groups = order
            .into_iter()
            .filter_map(|index| groups.get_mut(index)?.take())
            .collect();
        (groups, items)
    }

    pub async fn restore_delegation(
        &self,
        request: &mut llm::Request,
        delegation: Delegation<'_>,
    ) -> Result<Appended, ycoding_store::Error> {
        let Delegation {
            store,
            child,
            agent,
            resolver,
            local_skills,
            configuration,
            input_limit,
            automatic_budget,
            memory_budget,
        } = delegation;
        let Some(parent) = &child.parent_id else {
            return Ok(Appended::none());
        };
        let remaining = available(
            request,
            input_limit,
            automatic_budget.min(AUTOMATIC_TOKEN_LIMIT),
        );
        if remaining == 0 || !same_location(store, child) {
            return Ok(Appended::none());
        }
        let (moved, previous) = parent_references(store, parent).await?;
        if previous.is_empty() {
            return Ok(Appended::none());
        }
        let state = if previous
            .iter()
            .any(|item| item.kind == recall::Kind::Memory)
            && request
                .tools
                .iter()
                .any(|tool| tool.name.as_str() == Some("memory"))
        {
            repository_state(self.memory.clone(), child).await
        } else {
            None
        };
        let allowed = |action: &str, resource: &LosslessString| {
            self.allowed(&child.id, agent, action, resource)
        };
        let mut values = Vec::new();
        let mut items = Vec::new();
        let mut checks = Vec::new();
        let mut memory_revisions = Vec::new();
        let mut prior_cost = 0;
        let catalog = match resolver {
            Some(resolver) if previous.iter().any(|item| item.kind == recall::Kind::Skill) => {
                resolver.list().await.ok()
            }
            _ => None,
        };
        let active_skills = if catalog.is_some() {
            store.skills_async(parent, &[]).await?
        } else {
            Vec::new()
        };
        for mut item in previous {
            if item.rejection.is_some() {
                continue;
            }
            let value = match item.kind {
                ycoding_schema::recall::Kind::Memory => {
                    let Some(state) = state.as_ref() else {
                        continue;
                    };
                    let resource: LosslessString = state.root.to_string_lossy().as_ref().into();
                    if !allowed("memory", &resource) || !allowed("memory_read", &resource) {
                        continue;
                    }
                    let Some(id) = item.id.as_str() else { continue };
                    if item.source.id.as_str() != Some(format!("memory:repository/{id}").as_str()) {
                        continue;
                    }
                    let memory = self.memory.clone();
                    let state_owned = state.clone();
                    let id_owned = id.to_owned();
                    let expected_revision = item.source.revision.clone();
                    let Ok(Some(read)) = crate::exec::spawn_blocking(move || {
                        let read = memory.read_at(&state_owned, &id_owned).ok()?;
                        if expected_revision.as_str()
                            != Some(format!("sha256:{}", read.digest).as_str())
                        {
                            return None;
                        }
                        replay::current_memory(&id_owned, &read.content, &memory).then_some(read)
                    })
                    .await
                    else {
                        continue;
                    };
                    checks.push(("memory", resource.clone()));
                    checks.push(("memory_read", resource));
                    memory_revisions.push((id.to_owned(), read.digest.clone()));
                    serde_json::json!({"kind":"memory","scope":"repository","origin":state.repository.as_ref().map(|repo| &repo.id),"matches":[{"id":id,"mode":"delegation"}],"sha256":read.digest,"content":read.content})
                }
                ycoding_schema::recall::Kind::Skill => {
                    if item.source.id != item.id || local_skills.contains(&item.id) {
                        continue;
                    }
                    if !active_skills.iter().any(|status| {
                        status.id == item.id
                            && status.state == ycoding_schema::session_skill_status::State::Active
                            && item
                                .activation_message_id
                                .as_ref()
                                .is_none_or(|id| id == &status.activation_message_id)
                    }) {
                        continue;
                    }
                    let Some(resolver) = resolver else { continue };
                    let Some(info) = catalog
                        .as_ref()
                        .and_then(|items| items.iter().find(|info| info.id == item.id))
                    else {
                        continue;
                    };
                    if !super::skill::in_scope(info, child, configuration) {
                        continue;
                    }
                    if !allowed("skill", &item.id) {
                        continue;
                    }
                    let (Some(id), Ok(text)) = (item.id.as_str(), info.content.to_utf8()) else {
                        continue;
                    };
                    if super::activation::source(id, &text) != item.source {
                        continue;
                    }
                    let Ok(content) = resolver.instructions(info).await else {
                        continue;
                    };
                    if !allowed("skill", &item.id) {
                        continue;
                    }
                    let Ok(content) = content.to_utf8() else {
                        continue;
                    };
                    checks.push(("skill", item.id.clone()));
                    serde_json::json!({"kind":"skill","id":id,"content":content})
                }
            };
            item.activation_message_id = None;
            let existing = if item.kind == recall::Kind::Memory {
                values.iter().position(|source: &serde_json::Value| {
                    source["kind"] == "memory" && source["sha256"] == value["sha256"]
                })
            } else {
                None
            };
            if let Some(index) = existing {
                if let Some(matches) = values[index]["matches"].as_array_mut() {
                    matches.push(value["matches"][0].clone());
                }
            } else {
                values.push(value);
            }
            let memories = values
                .iter()
                .filter(|value| value["kind"] == "memory")
                .cloned()
                .collect::<Vec<_>>();
            let cost = message_tokens(&replay::message(true, &values));
            if cost > remaining
                || item.kind == ycoding_schema::recall::Kind::Memory
                    && message_tokens(&replay::message(true, &memories)) > memory_budget
            {
                if let Some(index) = existing {
                    if let Some(matches) = values[index]["matches"].as_array_mut() {
                        matches.pop();
                    }
                } else {
                    values.pop();
                }
                item =
                    super::activation::refused(item, ycoding_schema::recall::Rejection::OverBudget);
            } else {
                item.stage = ycoding_schema::recall::Stage::Restored;
                item.tokens = ycoding_schema::schema::NonNegativeInt::new(
                    cost.saturating_sub(prior_cost) as i64,
                )
                .ok();
                prior_cost = cost;
            }
            items.push(item);
        }
        if values.is_empty() {
            return Ok(Appended {
                items,
                ..Appended::none()
            });
        }
        let memory_recheck_failed = if let Some(state) = state {
            let memory = self.memory.clone();
            crate::exec::spawn_blocking(move || {
                memory.status(Scope::Repository).as_ref() != Ok(&state)
                    || memory_revisions.iter().any(|(id, digest)| {
                        !memory.read_at(&state, id).is_ok_and(|read| {
                            read.digest == *digest
                                && replay::current_memory(id, &read.content, &memory)
                        })
                    })
            })
            .await
            .unwrap_or(true)
        } else {
            false
        };
        if checks.iter().any(|(action, _)| *action == "skill") {
            let current = store.skills_async(parent, &[]).await?;
            if checks.iter().any(|(action, id)| {
                *action == "skill"
                    && !current.iter().any(|status| {
                        status.id == *id
                            && status.state == ycoding_schema::session_skill_status::State::Active
                            && active_skills.iter().any(|prior| {
                                prior.id == status.id
                                    && prior.activation_message_id == status.activation_message_id
                            })
                    })
            }) {
                return Ok(Appended::none());
            }
        }
        if checks
            .iter()
            .any(|(action, resource)| !allowed(action, resource))
            || memory_recheck_failed
            || !same_location(store, child)
        {
            return Ok(Appended::none());
        }
        let message = replay::message(true, &values);
        let context_tokens = message_tokens(&message);
        request.messages.push(message);
        Ok(Appended {
            injected: true,
            items,
            abstention: None,
            opportunity: None,
            context_tokens,
            budget: Some(remaining),
            searched: None,
            selection: Some(replay::Block::capture(
                Some(replay::binding(
                    child.id.as_lossless(),
                    parent.as_lossless(),
                    child.project_id.as_lossless(),
                    moved,
                )),
                values,
            )),
        })
    }

    pub async fn append(
        &self,
        session: &session::Id,
        agent: &LosslessString,
        history: &[session_message::Info],
        request: &mut llm::Request,
        window: Window,
        delivered: &[(String, String)],
    ) -> Appended {
        let Some(user) = history.iter().rev().find_map(|message| match message {
            session_message::Info::User(user) => Some(user),
            _ => None,
        }) else {
            return Appended::skipped(Opportunity::Ineligible);
        };
        let Ok(query) = shared_context::task_text(&user.text, user.metadata.as_ref()).to_utf8()
        else {
            return Appended::skipped(Opportunity::Ineligible);
        };
        let started = std::time::Instant::now();
        let local = follow_up(history, &query);
        operations::record(
            Metric::RecallQueryMicros,
            started.elapsed().as_micros().try_into().unwrap_or(u64::MAX),
            Outcome::Ok,
        );
        let query = Query {
            local,
            text: query,
            window,
            delivered,
            searched: None,
        };
        self.select(session, agent, request, query).await
    }

    pub async fn append_again(
        &self,
        session: &session::Id,
        agent: &LosslessString,
        request: &mut llm::Request,
        again: Again<'_>,
    ) -> Appended {
        let query = Query {
            local: follow_up(again.history, &again.text),
            text: again.text,
            window: again.window,
            delivered: again.delivered,
            searched: Some(again.searched),
        };
        self.select(session, agent, request, query).await
    }

    async fn select(
        &self,
        session: &session::Id,
        agent: &LosslessString,
        request: &mut llm::Request,
        query: Query<'_>,
    ) -> Appended {
        let Query {
            text: query,
            local,
            window:
                Window {
                    input_limit,
                    automatic_budget,
                },
            delivered,
            searched: seen,
        } = query;
        if !request
            .tools
            .iter()
            .any(|tool| tool.name.as_str() == Some("memory"))
        {
            return Appended::skipped(Opportunity::Ineligible);
        }
        if query.trim().is_empty() {
            return Appended::skipped(Opportunity::Ineligible);
        }
        let remaining = available(
            request,
            input_limit,
            automatic_budget.min(AUTOMATIC_TOKEN_LIMIT),
        );
        if remaining == 0 && seen.is_none() {
            return Appended::skipped(Opportunity::OutOfBudget);
        }
        let memory_for_status = self.memory.clone();
        let state =
            match crate::exec::spawn_blocking(move || memory_for_status.status(Scope::Repository))
                .await
            {
                Ok(Ok(state)) => state,
                Ok(Err(memory::Error::NotFound | memory::Error::Disabled)) => {
                    return Appended::skipped(Opportunity::Ineligible);
                }
                _ => return Appended::skipped(Opportunity::Failed),
            };
        let resource: LosslessString = state.root.to_string_lossy().as_ref().into();
        let allowed = || {
            ["memory", "memory_read"]
                .into_iter()
                .all(|action| self.allowed(session, agent, action, &resource))
        };
        if !state.enabled {
            return Appended::skipped(Opportunity::Ineligible);
        }
        let repeated = |key: &String| seen.is_some_and(|seen| seen.contains(key));
        if !allowed() {
            let searched = sha256(&format!("denied\n{query}"));
            if repeated(&searched) {
                return Appended::none();
            }
            return Appended {
                abstention: Some(recall::Abstention::Denied),
                searched: Some(searched),
                ..Appended::skipped(Opportunity::Ineligible)
            };
        }
        let memory = self.memory.clone();
        let approved = state.clone();
        let Ok(Ok(revision)) =
            crate::exec::spawn_blocking(move || memory.revision_at(&approved)).await
        else {
            return Appended::skipped(Opportunity::Failed);
        };
        let query_expanded = local.is_some();
        let task = query.clone();
        let query = local.unwrap_or(query);
        let searched = sha256(&format!(
            "{revision}\n{}\n{}",
            sha256(&task),
            sha256(&query)
        ));
        if repeated(&searched) {
            return Appended::none();
        }
        if query.trim().is_empty() {
            return Appended {
                searched: Some(searched),
                ..Appended::skipped(Opportunity::NoMatch)
            };
        }
        if remaining == 0 {
            return Appended {
                searched: Some(searched),
                ..Appended::skipped(Opportunity::OutOfBudget)
            };
        }
        let memory = self.memory.clone();
        let approved = state.clone();
        let delivered = delivered.to_vec();
        let started = std::time::Instant::now();
        let gathered =
            crate::exec::spawn_blocking(move || gather(&memory, &approved, &query, &delivered))
                .await;
        operations::record(
            Metric::RecallMicros,
            started.elapsed().as_micros().try_into().unwrap_or(u64::MAX),
            if matches!(&gathered, Ok(Ok(_))) {
                Outcome::Ok
            } else {
                Outcome::Failed
            },
        );
        let Ok(Ok((items, candidates, empty))) = gathered else {
            return Appended::skipped(Opportunity::Failed);
        };
        if !allowed() {
            return Appended::skipped(Opportunity::Ineligible);
        }
        let strong = |group: usize| {
            candidates.iter().any(|(index, item)| {
                *index == group
                    && item.rejection.is_none()
                    && matches!(item.method, recall::Method::Exact | recall::Method::Bm25)
            })
        };
        let remaining = if input_limit != i64::MAX
            && items.len() > 1
            && (0..items.len())
                .filter(|index| strong(*index))
                .take(2)
                .count()
                == 2
        {
            remaining.min(EXPANDED_SHARE)
        } else {
            remaining.min(MEMORY_TOKEN_LIMIT)
        };
        let (items, candidates) = if query_expanded {
            (items, candidates)
        } else {
            self.rank(session, task, &searched, remaining, (items, candidates))
                .await
        };
        let (selection, items) = suffix(items, candidates, remaining);
        let shown = selection
            .iter()
            .filter(|value| value["kind"] == "memory")
            .flat_map(|value| {
                let digest = value["sha256"].as_str();
                value["matches"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(move |found| {
                        Some((found["id"].as_str()?.to_owned(), digest?.to_owned()))
                    })
            })
            .collect::<Vec<_>>();
        let memory_recheck = self.memory.clone();
        let state_recheck = state.clone();
        let current = crate::exec::spawn_blocking(move || {
            let current = memory_recheck.status(Scope::Repository)?;
            let unchanged = current == state
                && shown.iter().all(|(id, digest)| {
                    memory_recheck.read_at(&current, id).is_ok_and(|read| {
                        read.digest == *digest
                            && replay::current_memory(id, &read.content, &memory_recheck)
                    })
                });
            Ok::<_, memory::Error>((current, unchanged))
        })
        .await;
        match current {
            Ok(Ok((current, unchanged))) if current == state_recheck && allowed() => {
                if !unchanged {
                    return Appended::skipped(Opportunity::Failed);
                }
            }
            Ok(Ok(_) | Err(memory::Error::NotFound | memory::Error::Disabled)) => {
                return Appended::skipped(Opportunity::Ineligible);
            }
            _ => return Appended::skipped(Opportunity::Failed),
        }
        if selection.is_empty() {
            let opportunity = if items
                .iter()
                .any(|item| item.rejection == Some(ycoding_schema::recall::Rejection::OverBudget))
            {
                Opportunity::OutOfBudget
            } else {
                empty
            };
            return Appended {
                items,
                budget: Some(remaining),
                searched: Some(searched),
                ..Appended::skipped(opportunity)
            };
        }
        let message = replay::message(false, &selection);
        let context_tokens = message_tokens(&message);
        request.messages.push(message);
        Appended {
            injected: true,
            items,
            abstention: None,
            opportunity: Some(Opportunity::Injected),
            context_tokens,
            budget: Some(remaining),
            searched: Some(searched),
            selection: Some(replay::Block::capture(None, selection)),
        }
    }

    pub async fn append_events(
        &self,
        session: &session::Id,
        agent: &LosslessString,
        request: &mut llm::Request,
        step: Step<'_>,
    ) -> Appended {
        let Step {
            events,
            budget,
            delivered,
            lessons,
            shown,
        } = step;
        let budget = budget.min(MEMORY_TOKEN_LIMIT);
        let (mut selection, mut items) = if request
            .tools
            .iter()
            .any(|tool| tool.name.as_str() == Some("memory"))
        {
            self.event_memories(session, agent, events, budget, delivered)
                .await
        } else {
            Default::default()
        };
        if let Some(lessons) = lessons {
            add_lessons(
                LessonSource {
                    lessons,
                    ranking: self
                        .ranking
                        .as_ref()
                        .filter(|_| agent.as_str() != Some(super::analysis::AGENT)),
                    session,
                },
                events,
                shown,
                budget,
                &mut selection,
                &mut items,
            )
            .await;
        }
        if selection.iter().any(|source| source["kind"] == "memory")
            && !self.still_current(session, agent, &selection).await
        {
            selection.retain(|source| source["kind"] != "memory");
            items.retain(|item| {
                item.source
                    .id
                    .as_str()
                    .is_some_and(|id| id.starts_with("harness:"))
            });
        }
        if selection.iter().all(|source| source["kind"] == "withheld") {
            return Appended {
                items,
                selection: (!selection.is_empty()).then(|| replay::Block::capture(None, selection)),
                ..Appended::none()
            };
        }
        let message = replay::message(false, &selection);
        let context_tokens = message_tokens(&message);
        request.messages.push(message);
        Appended {
            injected: true,
            items,
            context_tokens,
            selection: Some(replay::Block::capture(None, selection)),
            ..Appended::none()
        }
    }

    async fn still_current(
        &self,
        session: &session::Id,
        agent: &LosslessString,
        selection: &[serde_json::Value],
    ) -> bool {
        let Some(state) = crate::exec::spawn_blocking({
            let memory = self.memory.clone();
            move || memory.status(Scope::Repository).ok()
        })
        .await
        .ok()
        .flatten() else {
            return false;
        };
        let resource: LosslessString = state.root.to_string_lossy().as_ref().into();
        let allowed = || {
            ["memory", "memory_read"]
                .into_iter()
                .all(|action| self.allowed(session, agent, action, &resource))
        };
        if !state.enabled || !allowed() {
            return false;
        }
        let Some(repository) = &state.repository else {
            return false;
        };
        let mut revisions = Vec::new();
        for source in selection.iter().filter(|source| source["kind"] == "memory") {
            if source["origin"] != repository.id.as_str() {
                return false;
            }
            for matched in source["matches"].as_array().into_iter().flatten() {
                let (Some(id), Some(hash)) = (matched["id"].as_str(), source["sha256"].as_str())
                else {
                    return false;
                };
                revisions.push((id.to_owned(), hash.to_owned()));
            }
        }
        let memory = self.memory.clone();
        crate::exec::spawn_blocking(move || {
            revisions.iter().all(|(id, hash)| {
                memory.read_at(&state, id).is_ok_and(|r| {
                    r.digest == *hash && replay::current_memory(id, &r.content, &memory)
                })
            })
        })
        .await
        .unwrap_or(false)
            && allowed()
    }

    async fn event_memories(
        &self,
        session: &session::Id,
        agent: &LosslessString,
        events: &[Event],
        budget: usize,
        delivered: Vec<(String, String)>,
    ) -> (Vec<serde_json::Value>, Vec<ycoding_schema::recall::Item>) {
        let memory = self.memory.clone();
        let Ok(Ok(state)) =
            crate::exec::spawn_blocking(move || memory.status(Scope::Repository)).await
        else {
            return Default::default();
        };
        let resource: LosslessString = state.root.to_string_lossy().as_ref().into();
        let allowed = || {
            ["memory", "memory_read"]
                .into_iter()
                .all(|action| self.allowed(session, agent, action, &resource))
        };
        if !state.enabled || !allowed() {
            return Default::default();
        }
        let memory = self.memory.clone();
        let events = events
            .iter()
            .filter(|event| {
                &event.session == session && agent.as_str() == Some(event.agent.as_str())
            })
            .take(256)
            .cloned()
            .collect::<Vec<_>>();
        let Ok(Ok((sources, candidates))) =
            crate::exec::spawn_blocking(move || gather_events(&memory, &state, &events, delivered))
                .await
        else {
            return Default::default();
        };
        if !allowed() {
            return Default::default();
        }
        suffix(sources, candidates, budget)
    }

    pub async fn note_use(&self, ids: Vec<String>, text: String) {
        let memory = self.memory.clone();
        let _ = crate::exec::spawn_blocking(move || {
            let state = memory.status(Scope::Repository)?;
            memory.mark_used(&state, &ids, &text)
        })
        .await;
    }
}

async fn ranking(
    engine: &DecisionEngine,
    session: &session::Id,
    input: RecallAssessmentInput,
) -> Vec<usize> {
    let cancellation = Cancellation::default();
    let usual = input
        .candidates
        .iter()
        .filter_map(|candidate| candidate.id.parse().ok())
        .collect();
    let Some(outcome) = within_ranking_limit(
        &cancellation,
        assess_recall_candidates(engine, session, input, &cancellation),
    )
    .await
    else {
        return usual;
    };
    outcome
        .selected_ids
        .iter()
        .filter_map(|id| id.parse().ok())
        .collect()
}

struct LessonSource<'a> {
    lessons: &'a dyn Lessons,
    ranking: Option<&'a DecisionEngine>,
    session: &'a session::Id,
}

impl LessonSource<'_> {
    async fn ranked(
        &self,
        event: &Event,
        matched: Vec<(Lesson, Hit)>,
        budget: usize,
    ) -> Vec<(Lesson, Hit)> {
        let Some(engine) = self.ranking else {
            return matched;
        };
        let open = matched
            .iter()
            .enumerate()
            .filter(|(_, (lesson, _))| !lesson.withheld)
            .map(|(place, _)| place)
            .collect::<Vec<_>>();
        let revisions = open
            .iter()
            .map(|place| &matched[*place].0)
            .map(|lesson| format!("{}@{}", lesson.id, lesson.revision))
            .collect::<Vec<_>>()
            .join("\n");
        let candidates = open
            .iter()
            .map(|place| (place, &matched[*place]))
            .map(|(place, (lesson, hit))| RecallCandidate {
                id: place.to_string(),
                keys: Vec::new(),
                title: lesson.title.clone(),
                excerpt: lesson.text.chars().take(RANKING_EXCERPT).collect(),
                freshness: "unknown".to_owned(),
                trust: "unverified".to_owned(),
                clear: hit.same_path,
                estimated_tokens: context_pressure::estimate_json(
                    &ycoding_schema::JsonValue::String(lesson.text.as_str().into()),
                ) as usize,
            })
            .collect();
        let query = event.failure.as_ref().map_or_else(
            || format!("{} {}", event.tool, event.paths.join(" ")),
            |failure| {
                failure
                    .text
                    .chars()
                    .take(RANKING_EXCERPT)
                    .collect::<String>()
            },
        );
        let order = ranking(
            engine,
            self.session,
            RecallAssessmentInput {
                workflow: workflows::LESSONS,
                query,
                candidates,
                token_budget: budget,
                max_items: open.iter().filter(|place| **place < PER_EVENT).count(),
                invocation_key: Some(format!(
                    "lessons:{}",
                    sha256(&format!("{}\n{revisions}", event.call))
                )),
            },
        )
        .await;
        let mut matched = matched.into_iter().map(Some).collect::<Vec<_>>();
        let mut ranked = order.into_iter();
        (0..matched.len())
            .filter_map(|place| {
                let source = if open.contains(&place) {
                    ranked.next()?
                } else {
                    place
                };
                matched.get_mut(source)?.take()
            })
            .collect()
    }
}

async fn add_lessons(
    source: LessonSource<'_>,
    events: &[Event],
    mut seen: BTreeSet<String>,
    budget: usize,
    selection: &mut Vec<serde_json::Value>,
    items: &mut Vec<ycoding_schema::recall::Item>,
) {
    for event in events {
        let mut matched = source
            .lessons
            .candidates(event)
            .await
            .into_iter()
            .filter_map(|lesson| lesson.matches(event).map(|hit| (lesson, hit)))
            .filter(|(lesson, _)| !seen.contains(&lesson.id))
            .collect::<Vec<_>>();
        matched.sort_by_key(|(_, hit)| !hit.same_path);
        let matched = source.ranked(event, matched, budget).await;
        let mut deliveries = Vec::new();
        for (lesson, hit) in matched.into_iter().take(PER_EVENT) {
            seen.insert(lesson.id.clone());
            let delivery = Delivery {
                id: lesson.id.clone(),
                revision: lesson.revision.clone(),
                reason: hit.reason,
                withheld: lesson.withheld,
            };
            if lesson.withheld {
                selection.push(serde_json::json!({"kind":"withheld","id":lesson.id}));
                deliveries.push(delivery);
                continue;
            }
            let reason = match hit.reason {
                Reason::ToolError => "tool-error",
                Reason::Path => "path",
            };
            selection.push(serde_json::json!({"kind":"lesson","id":lesson.id,"revision":lesson.revision,"title":lesson.title,"text":lesson.text}));
            let fits = message_tokens(&replay::message(false, selection)) <= budget;
            let mut item = super::activation::memory_item(
                &format!("lesson/{}", lesson.id),
                &lesson.revision,
                reason,
                1.0,
                items.len(),
                &lesson.text,
            );
            item.method = recall::Method::Exact;
            item.scores = None;
            item.source = recall::Source {
                id: format!("harness:{}", lesson.id).into(),
                revision: lesson.revision.as_str().into(),
            };
            if fits {
                items.push(super::activation::delivered(item, budget));
                deliveries.push(delivery);
            } else {
                selection.pop();
                items.push(super::activation::refused(
                    item,
                    recall::Rejection::OverBudget,
                ));
            }
        }
        if !deliveries.is_empty() {
            source.lessons.delivered(event, &deliveries).await;
        }
    }
}

type Found = (
    Vec<serde_json::Value>,
    Vec<(usize, ycoding_schema::recall::Item)>,
);

fn gather_events(
    memory: &memory::Service,
    state: &memory::State,
    events: &[Event],
    delivered: Vec<(String, String)>,
) -> Result<Found, memory::Error> {
    let origin = &state.repository.as_ref().ok_or(memory::Error::NotFound)?.id;
    let mut seen = delivered.into_iter().collect::<BTreeSet<_>>();
    let mut sources = Vec::new();
    let mut candidates = Vec::new();
    let mut positions = BTreeMap::<String, usize>::new();
    for group in memory.events_at(state, events)? {
        let mut taken = 0;
        for hit in group {
            if taken == PER_EVENT || candidates.len() >= MAX_CANDIDATES {
                break;
            }
            let revision = format!("sha256:{}", hit.summary.digest);
            if !positions.contains_key(&hit.summary.digest)
                && seen.iter().any(|(_, prior)| prior == &revision)
            {
                continue;
            }
            if !seen.insert((hit.summary.id.clone(), revision)) {
                continue;
            }
            taken += 1;
            let reason = if hit.tool_error { "tool-error" } else { "path" };
            let mut item = memory_item(&hit.summary, reason, 1.0, candidates.len(), &hit.content);
            item.method = recall::Method::Exact;
            item.scores = None;
            let index = *positions
                .entry(hit.summary.digest.clone())
                .or_insert_with(|| {
                    let position = sources.len();
                    sources.push(serde_json::json!({
                        "kind":"memory", "scope":"repository", "origin":origin,
                        "matches":[], "sha256":hit.summary.digest, "content":hit.content
                    }));
                    position
                });
            candidates.push((index, item));
            if let Some(matches) = sources[index]["matches"].as_array_mut() {
                matches
                    .push(serde_json::json!({"id":hit.summary.id,"mode":"exact","reason":reason}));
            }
        }
    }
    Ok((sources, candidates))
}

type Gathered = (
    Vec<serde_json::Value>,
    Vec<(usize, ycoding_schema::recall::Item)>,
    Opportunity,
);

fn gather(
    memory: &memory::Service,
    state: &memory::State,
    query: &str,
    delivered: &[(String, String)],
) -> Result<Gathered, memory::Error> {
    let origin = &state.repository.as_ref().ok_or(memory::Error::NotFound)?.id;
    let result = memory.prompt_candidates(state, query, MAX_CANDIDATES, delivered)?;
    let mut empty = if result.hits.is_empty() {
        Opportunity::NoMatch
    } else {
        Opportunity::BelowThreshold
    };
    let mut groups = BTreeMap::<String, (Vec<serde_json::Value>, String)>::new();
    let mut order = Vec::new();
    let mut hits = Vec::new();
    for hit in result.hits {
        let Some(candidate) = hit.automatic.as_ref() else {
            continue;
        };
        empty = Opportunity::Rejected;
        let reason = candidate.reason.as_str();
        if result.warnings.iter().any(|w| w.id == hit.summary.id) {
            continue;
        }
        let Ok(read) = memory.read_at(state, &hit.summary.id) else {
            continue;
        };
        if read.digest != hit.summary.digest {
            continue;
        }
        let mut item = memory_item(&hit.summary, reason, hit.score, hits.len(), &read.content);
        let ranked = super::activation::item(
            candidate,
            item.source.clone(),
            None,
            item.tokens.map_or(0, |n| n.get()),
        );
        item.method = ranked.method;
        item.scores = ranked.scores;
        if hit.summary.signals.stale
            || !hit.summary.meta.status.current()
            || hit.summary.meta.superseded_by.is_some()
        {
            hits.push((
                String::new(),
                super::activation::refused(item, ycoding_schema::recall::Rejection::Stale),
            ));
            continue;
        }
        if delivered
            .iter()
            .any(|(_, revision)| item.source.revision.as_str() == Some(revision.as_str()))
        {
            hits.push((
                String::new(),
                super::activation::refused(item, ycoding_schema::recall::Rejection::Duplicate),
            ));
            continue;
        }
        hits.push((read.digest.clone(), item));
        let group = groups.entry(read.digest.clone()).or_insert_with(|| {
            order.push(read.digest);
            (Vec::new(), read.content)
        });
        group.0.push(
            serde_json::json!({"id":read.id,"mode":match candidate.method {
                crate::resources::recall::candidate::Method::Semantic => "semantic",
                crate::resources::recall::candidate::Method::Rrf => "hybrid",
                _ => "lexical",
            },"reason":reason}),
        );
    }
    let positions = order.clone();
    let items = order.into_iter().filter_map(|digest| {
        let (matches,content)=groups.remove(&digest)?;
        Some(serde_json::json!({"kind":"memory","scope":"repository","origin":origin,"matches":matches,"sha256":digest,"content":content}))
    }).collect();
    let candidates = hits
        .into_iter()
        .filter_map(|(digest, item)| {
            if item.stage == ycoding_schema::recall::Stage::Rejected {
                Some((usize::MAX, item))
            } else {
                Some((positions.iter().position(|d| *d == digest)?, item))
            }
        })
        .collect();
    Ok((items, candidates, empty))
}

fn ranked_candidate(
    index: usize,
    group: &serde_json::Value,
    items: &[(usize, recall::Item)],
) -> RecallCandidate {
    let members = || {
        items
            .iter()
            .filter(move |(group, _)| *group == index)
            .map(|(_, item)| item)
    };
    let okf = members().find_map(|item| item.okf.as_ref());
    let title = members()
        .filter_map(|item| item.id.to_utf8().ok())
        .collect::<Vec<_>>()
        .join(", ");
    RecallCandidate {
        id: index.to_string(),
        keys: members()
            .filter(|item| item.kind == recall::Kind::Memory)
            .filter_map(|item| item.id.to_utf8().ok())
            .collect(),
        title,
        excerpt: group["content"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(RANKING_EXCERPT)
            .collect(),
        freshness: match okf.map(|okf| okf.freshness) {
            Some(recall::Freshness::Fresh) => "fresh",
            Some(recall::Freshness::Stale) => "stale",
            _ => "unknown",
        }
        .to_owned(),
        trust: match okf.map(|okf| okf.trust) {
            Some(recall::Trust::Trusted) => "trusted",
            _ => "unverified",
        }
        .to_owned(),
        clear: members().any(|item| item.method == recall::Method::Exact),
        estimated_tokens: message_tokens(&replay::message(false, std::slice::from_ref(group))),
    }
}

fn memory_item(
    summary: &memory::Summary,
    reason: &str,
    score: f64,
    rank: usize,
    content: &str,
) -> ycoding_schema::recall::Item {
    use memory::okf::{Deadline, Status, Trust};
    use ycoding_schema::recall;

    let mut item =
        super::activation::memory_item(&summary.id, &summary.digest, reason, score, rank, content);
    item.source.id = format!("memory:repository/{}", summary.id).into();
    if reason != "lexical"
        && let Some(scores) = &mut item.scores
    {
        scores.bm25 = None;
    }
    if (1..=128).contains(&summary.type_.len()) {
        item.okf = Some(recall::Okf {
            kind: summary.type_.clone(),
            trust: match summary.signals.trust {
                Trust::Unverified => recall::Trust::Unverified,
                Trust::MachineConfirmed | Trust::HumanReviewed => recall::Trust::Trusted,
            },
            freshness: match &summary.meta.stale_after {
                Deadline::Absent | Deadline::Malformed(_) => recall::Freshness::Unknown,
                Deadline::At(_) if summary.signals.stale => recall::Freshness::Stale,
                Deadline::At(_) => recall::Freshness::Fresh,
            },
            lifecycle: match &summary.meta.status {
                Status::Stable => recall::Lifecycle::Active,
                Status::Draft => recall::Lifecycle::Draft,
                Status::Deprecated if summary.meta.superseded_by.is_some() => {
                    recall::Lifecycle::Superseded
                }
                Status::Deprecated => recall::Lifecycle::Deprecated,
                Status::Unknown(status) if status.eq_ignore_ascii_case("archived") => {
                    recall::Lifecycle::Archived
                }
                Status::Unknown(_) => recall::Lifecycle::Unknown,
            },
        });
    }
    item
}

fn suffix(
    items: Vec<serde_json::Value>,
    candidates: Vec<(usize, ycoding_schema::recall::Item)>,
    budget: usize,
) -> (Vec<serde_json::Value>, Vec<ycoding_schema::recall::Item>) {
    let mut selected = Vec::new();
    let mut fitted = BTreeMap::new();
    let mut previous = 0;
    for (group, item) in items.into_iter().enumerate() {
        selected.push(item);
        let message = replay::message(false, &selected);
        let tokens = message_tokens(&message);
        if selected.len() <= 5 && tokens <= budget {
            fitted.insert(group, tokens.saturating_sub(previous));
            previous = tokens;
        } else {
            selected.pop();
        }
    }
    let candidates: Vec<recall::Item> = candidates
        .into_iter()
        .map(|(group, item)| {
            if item.stage == ycoding_schema::recall::Stage::Rejected {
                item
            } else if let Some(tokens) = fitted.get_mut(&group) {
                let mut item = super::activation::delivered(item, budget);
                item.tokens =
                    ycoding_schema::schema::NonNegativeInt::new(std::mem::take(tokens) as i64).ok();
                item
            } else {
                super::activation::refused(item, ycoding_schema::recall::Rejection::OverBudget)
            }
        })
        .collect();
    crate::observability::retrieval::Work::ReferenceRejected.record(
        candidates
            .iter()
            .filter(|item| item.rejection.is_some())
            .count() as u64,
    );
    (selected, candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::{DomainDecode, DomainEncode, recall};

    #[test]
    fn memory_events_use_scope_qualified_source() {
        let content = "---\ntype: Decision\n---\nexample\n";
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let summary = memory::format::parse("path/example", content, now)
            .unwrap()
            .summary;
        let item = memory_item(&summary, "lexical", 1.0, 0, content);
        assert_eq!(
            item.source.id.as_str(),
            Some("memory:repository/path/example")
        );
        assert_eq!(
            item.source.revision.as_str(),
            Some(format!("sha256:{}", summary.digest).as_str())
        );
    }

    #[test]
    fn exact_memory_match_does_not_claim_a_bm25_score() {
        let content = "---\ntype: Decision\n---\nexample\n";
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let summary = memory::format::parse("path/example", content, now)
            .unwrap()
            .summary;
        let exact = memory_item(&summary, "exact-id", 1.0, 0, content);
        assert_eq!(exact.method, recall::Method::Exact);
        assert_eq!(exact.scores.unwrap().bm25, None);
        let lexical = memory_item(&summary, "lexical", 2.0, 0, content);
        assert_eq!(lexical.method, recall::Method::Bm25);
        assert_eq!(lexical.scores.unwrap().bm25, Some(2.0));
    }

    #[test]
    fn memory_events_report_source_and_okf_metadata() {
        let cases = [
            (
                "",
                recall::Trust::Unverified,
                recall::Freshness::Unknown,
                recall::Lifecycle::Active,
            ),
            (
                "verified: [{ by: \"human:reviewer\", at: \"2025-01-01T00:00:00Z\" }]\nstale_after: \"2099-01-01T00:00:00Z\"\nstatus: draft\n",
                recall::Trust::Trusted,
                recall::Freshness::Fresh,
                recall::Lifecycle::Draft,
            ),
            (
                "stale_after: \"2020-01-01T00:00:00Z\"\nstatus: deprecated\nsuperseded_by: replacement\n",
                recall::Trust::Unverified,
                recall::Freshness::Stale,
                recall::Lifecycle::Superseded,
            ),
            (
                "stale_after: tomorrow\nstatus: archived\n",
                recall::Trust::Unverified,
                recall::Freshness::Unknown,
                recall::Lifecycle::Archived,
            ),
            (
                "status: other\n",
                recall::Trust::Unverified,
                recall::Freshness::Unknown,
                recall::Lifecycle::Unknown,
            ),
            (
                "status: { unexpected: value }\n",
                recall::Trust::Unverified,
                recall::Freshness::Unknown,
                recall::Lifecycle::Unknown,
            ),
            (
                "status: deprecated\n",
                recall::Trust::Unverified,
                recall::Freshness::Unknown,
                recall::Lifecycle::Deprecated,
            ),
        ];
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        for (fields, trust, freshness, lifecycle) in cases {
            let content = format!("---\ntype: Decision\n{fields}---\nexample\n");
            let summary = memory::format::parse("path/example", &content, now)
                .unwrap()
                .summary;
            let item = memory_item(&summary, "lexical", 1.0, 0, &content);
            let okf = item.okf.as_ref().expect("OKF metadata is present");
            assert_eq!(okf.kind.as_str(), Some("Decision"));
            assert_eq!(
                (okf.trust, okf.freshness, okf.lifecycle),
                (trust, freshness, lifecycle)
            );
            assert_eq!(
                item.source.id.as_str(),
                Some("memory:repository/path/example")
            );
            assert_eq!(
                item.source.revision.as_str(),
                Some(format!("sha256:{}", summary.digest).as_str())
            );
            assert_eq!(recall::Item::decode(&item.encode()).unwrap(), item);
        }

        let content = format!("---\ntype: {}\n---\nexample\n", "😀".repeat(64));
        let summary = memory::format::parse("long-type", &content, now)
            .unwrap()
            .summary;
        let item = memory_item(&summary, "lexical", 1.0, 0, &content);
        assert_eq!(item.okf.as_ref().unwrap().kind, summary.type_);
        assert_eq!(recall::Item::decode(&item.encode()).unwrap(), item);

        let content = format!("---\ntype: {}\n---\nexample\n", "z".repeat(129));
        let summary = memory::format::parse("long-type", &content, now)
            .unwrap()
            .summary;
        let item = memory_item(&summary, "lexical", 1.0, 0, &content);
        assert!(item.okf.is_none());
        assert_eq!(recall::Item::decode(&item.encode()).unwrap(), item);
    }

    #[test]
    fn automatic_skills_share_token_headroom_and_leave_explicit_history_intact() {
        let mut request =
            llm::Request::new(ycoding_ai::route::Route::openai_responses().model("fixture"));
        let skill = |id: &str, text: &str| {
            let mut message = llm::Message::user(text);
            message.id = Some(id.into());
            message
        };
        let explicit = skill("msg_selected", &"x".repeat(9000));
        let fitting = skill("msg_fitting", &"語".repeat(2500));
        let oversized = skill("msg_large", &"a".repeat(9000));
        request.messages = vec![explicit.clone()];
        let mandatory = compaction_gate::estimated_provider_input_tokens(&request);
        let cost = message_tokens(&fitting);
        let ids = ["msg_large".into(), "msg_fitting".into()]
            .into_iter()
            .collect();
        for (headroom, fits) in [(cost, true), (cost - 1, false)] {
            request.messages = vec![oversized.clone(), explicit.clone(), fitting.clone()];
            let (_, omitted, tokens) = fit_automatic(
                &mut request,
                &ids,
                &mut BTreeMap::new(),
                mandatory + headroom as i64,
            );
            assert!(omitted.contains(&LosslessString::from("msg_large")));
            assert_eq!(
                omitted.contains(&LosslessString::from("msg_fitting")),
                !fits
            );
            assert_eq!(request.messages.first(), Some(&explicit));
            assert_eq!(request.messages.contains(&fitting), fits);
            assert_eq!(tokens.automatic_skill, if fits { cost } else { 0 });
            assert_eq!(tokens.replay, 0);
        }
    }

    #[test]
    fn automatic_context_stays_within_2816_tokens_in_every_order() {
        let skill = |position: usize, size: usize| {
            let mut message = llm::Message::user("x".repeat(size).as_str());
            message.id = Some(format!("msg_{position}").into());
            message
        };
        let memory = |size: usize| {
            super::replay::message(
                false,
                &[serde_json::json!({"kind":"memory","content":"y".repeat(size)})],
            )
        };
        let sizes = [400, 1600, 2700, 7600];
        let mut largest = 0;
        for combination in 0..8usize.pow(4) {
            let choices = (0..4)
                .map(|position| combination / 8usize.pow(position) % 8)
                .collect::<Vec<_>>();
            let mut request =
                llm::Request::new(ycoding_ai::route::Route::openai_responses().model("fixture"));
            let mut skills = BTreeSet::new();
            let mut replayed = BTreeMap::new();
            for (position, choice) in choices.iter().enumerate() {
                let size = sizes[choice % 4];
                if choice / 4 == 0 {
                    let message = skill(position, size);
                    skills.insert(message.id.clone().unwrap());
                    request.messages.push(message);
                } else {
                    replayed.insert(position, vec![("id".to_owned(), "sha256:x".to_owned())]);
                    request.messages.push(memory(size));
                }
            }
            let (remaining, _, tokens) =
                fit_automatic(&mut request, &skills, &mut replayed, 1_000_000);
            let total = tokens.automatic_skill + tokens.replay;
            assert!(
                total + remaining <= 2816,
                "{choices:?}: {total} + {remaining}"
            );
            assert!(remaining <= 768);
            largest = largest.max(total);
        }
        assert!(largest > 2048, "memory has its own share: {largest}");
    }

    #[test]
    fn an_already_sent_reference_survives_an_extra_turn_when_only_its_selection_margin_is_tight() {
        let mut request =
            llm::Request::new(ycoding_ai::route::Route::openai_responses().model("fixture"));
        let original = llm::Message::user("first prompt");
        let reference = super::replay::message(
            false,
            &[serde_json::json!({"kind":"memory", "content":"x".repeat(800)})],
        );
        let answer = llm::Message::assistant(vec![llm::Part::Text("answer".into())]);
        let next = llm::Message::user("next prompt");
        request.messages = vec![original, reference, answer, next];
        let before = request.messages.clone();
        let limit = compaction_gate::estimated_provider_input_tokens(&request);
        let mut delivered = [(
            1,
            vec![("review/fixture".to_owned(), "sha256:fixture".to_owned())],
        )]
        .into_iter()
        .collect();
        let (_, omitted, _) = fit_automatic(&mut request, &BTreeSet::new(), &mut delivered, limit);
        assert_eq!(request.messages, before);
        assert!(omitted.is_empty());
        assert!(delivered.contains_key(&1));
    }

    #[test]
    fn replay_uses_provider_headroom_without_truncating_the_reference() {
        let mut request =
            llm::Request::new(ycoding_ai::route::Route::openai_responses().model("fixture"));
        let prompt = llm::Message::user("next prompt");
        let reference = super::replay::message(
            false,
            &[serde_json::json!({
                "kind": "memory", "matches": [{"id":"review/fixture"}], "content": "x".repeat(800),
            })],
        );
        request.messages = vec![prompt.clone()];
        let mandatory = compaction_gate::estimated_provider_input_tokens(&request);
        let cost = message_tokens(&reference);
        for (headroom, fits) in [(cost, true), (cost - 1, false)] {
            request.messages = vec![reference.clone(), prompt.clone()];
            let mut replayed = [(
                0,
                vec![("review/fixture".to_owned(), "sha256:fixture".to_owned())],
            )]
            .into_iter()
            .collect();
            let (remaining, omitted, tokens) = fit_automatic(
                &mut request,
                &BTreeSet::new(),
                &mut replayed,
                mandatory + headroom as i64,
            );
            assert!(omitted.is_empty());
            assert_eq!(replayed.len(), usize::from(fits));
            assert_eq!(request.messages.last(), Some(&prompt));
            assert_eq!(request.messages.contains(&reference), fits);
            assert_eq!(remaining, if fits { 0 } else { headroom });
            assert_eq!(tokens.replay, if fits { cost } else { 0 });
            assert_eq!(tokens.automatic_skill, 0);
        }
    }

    #[test]
    fn oversized_first_group_does_not_claim_later_delivery() {
        let large = serde_json::json!({"id":"large","content":"x".repeat(4096)});
        let small = serde_json::json!({"matches":["small","small-alias"],"content":"fits"});
        let candidates = ["large", "small", "small-alias"]
            .into_iter()
            .enumerate()
            .map(|(index, id)| {
                let item = super::super::activation::memory_item(id, id, "lexical", 1.0, index, id);
                let group = usize::from(index != 0);
                (group, item)
            })
            .collect::<Vec<_>>();
        let (message, candidates) = suffix(vec![large, small], candidates, 512);
        assert_eq!(message.len(), 1);
        let message = super::replay::message(false, &message);
        let serialized = ycoding_schema::stringify_json(&context_pressure::message_value(&message));
        assert!(serialized.contains("small"));
        assert!(serialized.contains("small-alias"));
        assert!(!serialized.contains("large"));
        assert_eq!(candidates[0].stage, ycoding_schema::recall::Stage::Rejected);
        assert_eq!(
            candidates[0].rejection,
            Some(ycoding_schema::recall::Rejection::OverBudget)
        );
        assert_eq!(candidates[1].stage, ycoding_schema::recall::Stage::Injected);
        assert_eq!(candidates[2].stage, ycoding_schema::recall::Stage::Injected);
    }

    #[test]
    fn provenance_and_body_fit_together_or_are_omitted() {
        let item = serde_json::json!({"kind":"memory","origin":"repository","ids":["build/linker"],"content":"診断"});
        let candidate = super::super::activation::memory_item(
            "build/linker",
            "digest",
            "lexical",
            1.0,
            0,
            "診断",
        );
        let full = suffix(vec![item.clone()], vec![(0, candidate.clone())], 2048).0;
        let used = message_tokens(&super::replay::message(false, &full));
        let (message, candidates) = suffix(vec![item.clone()], vec![(0, candidate.clone())], used);
        assert_eq!(message, full);
        assert_eq!(candidates[0].stage, ycoding_schema::recall::Stage::Injected);
        let (message, candidates) = suffix(vec![item], vec![(0, candidate)], used - 1);
        assert!(message.is_empty());
        assert_eq!(candidates[0].stage, ycoding_schema::recall::Stage::Rejected);
    }
}
