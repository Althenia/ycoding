use super::{store::Service, usage_activity, usage_read};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::Arc,
};
use ycoding_schema::{
    DecodeError, DomainEncode, JsonValue, LosslessString, money,
    provider_request::{CostProvenance, Source},
    schema::{Finite, NonNegativeInt},
    session, token_usage,
    usage_accounting::{
        Attribution, Breakdown, Cost, Helper, History, PromptCost, PromptCosts, PromptInput,
        Status, TaskCost, TaskCosts, TaskInput,
    },
    usage_anchor,
};
use ycoding_store::{
    KeyPart, Snapshot, TableSpec,
    analytics::{self, UsageCost, UsageCostPrompt, UsageCostScope, UsageCostUnit, UsageData},
    session::SessionTable,
    tuple_key,
    usage_cells::{Cell, CellTable},
};

const DAY: i64 = 86_400_000;

pub struct Context<'a> {
    pub now: i64,
    pub records_days: i64,
    pub active: &'a BTreeSet<session::Id>,
}

#[derive(Debug)]
pub enum Error {
    SessionNotFound(session::Id),
    Unavailable(String),
    Store(ycoding_store::Error),
}

impl From<ycoding_store::Error> for Error {
    fn from(error: ycoding_store::Error) -> Self {
        Self::Store(error)
    }
}

impl From<DecodeError> for Error {
    fn from(error: DecodeError) -> Self {
        Self::Store(ycoding_store::Error::Record(Box::new(error)))
    }
}

type AnchorKey = (LosslessString, LosslessString);
pub(crate) type Staged = (
    BTreeMap<LosslessString, UsageCostScope>,
    BTreeMap<AnchorKey, UsageCostPrompt>,
);

pub(crate) fn stage(snapshot: &Snapshot, data: &UsageData) -> Result<Staged, ycoding_store::Error> {
    let mut own = BTreeMap::<LosslessString, (UsageCostUnit, UsageCost)>::new();
    let mut prompts = BTreeMap::<AnchorKey, UsageCostPrompt>::new();
    let family = LosslessString::from("session");
    let start = tuple_key(&[KeyPart::String(&family), KeyPart::I64(900_000)]);
    let end = usage_read::upper(&start);
    let mut after = None;
    loop {
        let rows = snapshot.scan::<CellTable>(
            after
                .as_deref()
                .map_or(Bound::Included(start.as_slice()), Bound::Excluded),
            Bound::Excluded(&end),
            analytics::BATCH_SIZE,
        )?;
        let Some(last) = rows.last() else {
            break;
        };
        after = Some(CellTable::primary_key(last));
        for mut cell in rows {
            if !data.sessions.contains_key(&cell.dimensions.session_id) {
                continue;
            }
            let key = cell.key();
            let (corrections, _) = usage_read::correct(data, &key, &mut cell)?;
            usage_read::resolve_anchor(data, &mut cell);
            let cost = cost(&cell, corrections);
            let dimensions = cell.dimensions;
            let (unit, unattributed) = own.entry(dimensions.session_id.clone()).or_default();
            add_source(unit, &dimensions.source, &cost)?;
            match dimensions.anchor_session_id.zip(dimensions.anchor_input_id) {
                None => add(unattributed, &cost)?,
                Some(anchor) if within(data, &dimensions.session_id, &anchor.0) => {
                    let main = dimensions.session_id == anchor.0;
                    let prompt = prompts.entry(anchor).or_default();
                    add_unit(&mut prompt.unit, &dimensions.source, main, &cost)?;
                }
                Some(_) => {}
            }
        }
        std::thread::yield_now();
    }
    for (id, member) in &data.sessions {
        if let Some(anchor) = &member.current_anchor {
            prompts
                .entry(anchor_key(anchor))
                .or_default()
                .holders
                .push(id.clone());
        }
    }
    let empty_unit = Arc::<UsageCostUnit>::default();
    let empty_cost = Arc::<UsageCost>::default();
    let mut scopes = data
        .sessions
        .keys()
        .map(|id| {
            (
                id.clone(),
                UsageCostScope {
                    unit: empty_unit.clone(),
                    unattributed: empty_cost.clone(),
                    oldest: i64::MAX,
                    pruned_through: None,
                    task_active: false,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    for (index, (id, member)) in data.sessions.iter().enumerate() {
        let task_active = data
            .tasks
            .get(id)
            .is_some_and(|task| active_task(&task.state));
        let cells = own.get(id);
        for ancestor in ancestors(data, id) {
            let scope = scopes
                .get_mut(ancestor)
                .ok_or(ycoding_store::Error::Rejected("Usage member is missing"))?;
            scope.oldest = scope.oldest.min(member.time_created);
            scope.pruned_through = scope.pruned_through.max(member.pruned_through);
            scope.task_active |= task_active;
            if let Some((unit, unattributed)) = cells {
                merge(Arc::make_mut(&mut scope.unit), unit, ancestor == id)?;
                if unattributed.requests > 0 {
                    add(Arc::make_mut(&mut scope.unattributed), unattributed)?;
                }
            }
        }
        if index.is_multiple_of(128) {
            std::thread::yield_now();
        }
    }
    Ok((scopes, prompts))
}

fn cost(cell: &Cell, corrections: i64) -> UsageCost {
    let counts = &cell.counts;
    let amounts = &cell.amounts;
    UsageCost {
        requests: counts[0],
        tokens: std::array::from_fn(|index| amounts[index + 1].clone()),
        known: amounts[0].clone(),
        priced: counts[6],
        partial: cell.partial_cost_requests,
        unpriced: counts[0] - counts[6],
        catalog: corrections > 0,
    }
}

fn ancestors<'a>(
    data: &'a UsageData,
    id: &'a LosslessString,
) -> impl Iterator<Item = &'a LosslessString> {
    std::iter::successors(data.sessions.get_key_value(id), |(_, member)| {
        member
            .parent
            .as_ref()
            .and_then(|parent| data.sessions.get_key_value(parent))
    })
    .map(|(id, _)| id)
    .take(data.sessions.len())
}

fn within(data: &UsageData, member: &LosslessString, ancestor: &LosslessString) -> bool {
    ancestors(data, member).any(|id| id == ancestor)
}

fn active_task(state: &LosslessString) -> bool {
    matches!(
        state.as_str(),
        Some("starting" | "running" | "waiting" | "paused" | "cancelling")
    )
}

impl Service {
    pub fn prompt_costs(
        &self,
        id: &session::Id,
        input: &PromptInput,
        context: &Context<'_>,
    ) -> Result<PromptCosts, Error> {
        let (snapshot, data) = self.published(id)?;
        drop(snapshot);
        let scope = &data.cost_scopes[id.as_lossless()];
        let live = Live::new(&self.client, context);
        let history = coverage([scope], context);
        let empty = UsageCostPrompt::default();
        let mut units = Vec::new();
        for input_id in &input.input_ids {
            let requested = usage_anchor::Ref {
                session_id: id.clone(),
                input_id: input_id.clone(),
            };
            let (resolved, started) = hint(&data, &requested)?;
            if resolved.as_ref().is_some_and(|anchor| anchor != &requested) {
                continue;
            }
            let valid = resolved.is_some();
            let key = anchor_key(&requested);
            let prompt = data.cost_prompts.get(&key).unwrap_or(&empty);
            let retained = valid && started.is_some_and(|started| started >= history.since);
            let attribution = if !valid {
                "unattributed"
            } else if scope.unattributed.requests == 0 {
                "complete"
            } else {
                "partial"
            };
            let parts = parts(&prompt.unit, attribution == "complete" && retained)?;
            let active = live.anchors.contains(&key)
                || prompt.holders.iter().any(|holder| {
                    within(&data, holder, id.as_lossless()) && live.active(&data, holder)
                });
            units.push(PromptCost {
                status: status(active),
                anchor: requested,
                attribution: Attribution(attribution.into()),
                history: history_label(retained),
                total: parts.total,
                main: parts.main,
                children: parts.children,
                helpers: parts.helpers,
            });
        }
        Ok(PromptCosts {
            units,
            unattributed: breakdown(&scope.unattributed, false)?,
            history: history_label(history.retained),
        })
    }

    pub fn task_costs(
        &self,
        id: &session::Id,
        input: &TaskInput,
        context: &Context<'_>,
    ) -> Result<TaskCosts, Error> {
        let (snapshot, data) = self.published(id)?;
        let mut selected = Vec::new();
        for session_id in &input.session_ids {
            let key = session_id.as_lossless();
            usage_read::identity(key)?;
            let Some(scope) = data.cost_scopes.get(key) else {
                if snapshot.get::<SessionTable>(&super::key(key))?.is_some() {
                    return Err(self.unavailable());
                }
                return Err(Error::SessionNotFound(session_id.clone()));
            };
            let task = data
                .tasks
                .get(key)
                .filter(|_| within(&data, key, id.as_lossless()))
                .ok_or_else(|| Error::SessionNotFound(session_id.clone()))?;
            selected.push((session_id, scope, task));
        }
        drop(snapshot);
        let chosen = selected
            .iter()
            .map(|(session_id, _, _)| session_id.as_lossless())
            .collect::<BTreeSet<_>>();
        let outer = selected
            .iter()
            .filter(|(session_id, _, _)| {
                !ancestors(&data, session_id.as_lossless())
                    .skip(1)
                    .any(|ancestor| chosen.contains(ancestor))
            })
            .map(|(_, scope, _)| *scope)
            .collect::<Vec<_>>();
        let mut total = UsageCost::default();
        for scope in &outer {
            add(&mut total, &scope.unit.total)?;
        }
        let history = coverage(outer.iter().copied(), context);
        let live = Live::new(&self.client, context);
        Ok(TaskCosts {
            tasks: selected
                .into_iter()
                .map(|(session_id, scope, task)| {
                    let retained = task.time_created >= coverage([scope], context).since;
                    let parts = parts(&scope.unit, retained)?;
                    let active = scope.task_active
                        || live
                            .sessions
                            .iter()
                            .any(|member| within(&data, member, session_id.as_lossless()));
                    Ok(TaskCost {
                        session_id: session_id.clone(),
                        usage_anchor: task.anchor.clone(),
                        status: status(active),
                        attribution: Attribution("complete".into()),
                        history: history_label(retained),
                        total: parts.total,
                        main: parts.main,
                        children: parts.children,
                        helpers: parts.helpers,
                    })
                })
                .collect::<Result<_, Error>>()?,
            total: breakdown(&total, history.retained)?,
            history: history_label(history.retained),
        })
    }

    fn published(&self, id: &session::Id) -> Result<(Snapshot, Arc<UsageData>), Error> {
        let snapshot = self.client.snapshot()?;
        if snapshot
            .get::<SessionTable>(&super::key(id.as_lossless()))?
            .is_none()
        {
            return Err(Error::SessionNotFound(id.clone()));
        }
        let data = match self
            .client
            .analytics()
            .and_then(|handle| handle.usage_data_latest_in(&snapshot))
        {
            Ok(data) => data,
            Err(analytics::Error::Unavailable | analytics::Error::Preparation) => None,
            Err(error) => return Err(usage_read::analytics_error(error).into()),
        };
        match data.filter(|data| data.cost_scopes.contains_key(id.as_lossless())) {
            Some(data) => Ok((snapshot, data)),
            None => Err(self.unavailable()),
        }
    }

    fn unavailable(&self) -> Error {
        Error::Unavailable(self.usage_unavailable_reason())
    }
}

fn hint(
    data: &UsageData,
    requested: &usage_anchor::Ref,
) -> Result<(Option<usage_anchor::Ref>, Option<i64>), Error> {
    usage_read::identity(requested.session_id.as_lossless())?;
    usage_read::identity(requested.input_id.as_lossless())?;
    let key = ycoding_schema::stringify_json(&JsonValue::Array(vec![
        requested.session_id.encode(),
        requested.input_id.encode(),
    ]));
    Ok(data
        .hints
        .get(&key)
        .map(|hint| (hint.resolved.clone(), hint.started))
        .unwrap_or((None, None)))
}

fn anchor_key(anchor: &usage_anchor::Ref) -> AnchorKey {
    (
        anchor.session_id.as_lossless().clone(),
        anchor.input_id.as_lossless().clone(),
    )
}
fn status(active: bool) -> Status {
    Status(if active { "so-far" } else { "settled" }.into())
}
fn history_label(retained: bool) -> History {
    History(if retained { "retained" } else { "partial" }.into())
}

struct Coverage {
    since: i64,
    retained: bool,
}
fn coverage<'a>(
    scopes: impl IntoIterator<Item = &'a UsageCostScope>,
    context: &Context<'_>,
) -> Coverage {
    let mut since = context
        .now
        .saturating_sub(context.records_days.saturating_mul(DAY));
    let mut oldest = i64::MAX;
    for scope in scopes {
        if let Some(pruned) = scope.pruned_through {
            since = since.max(pruned.saturating_add(1));
        }
        oldest = oldest.min(scope.oldest);
    }
    Coverage {
        since,
        retained: oldest >= since,
    }
}

struct Live {
    sessions: BTreeSet<LosslessString>,
    anchors: BTreeSet<AnchorKey>,
}
impl Live {
    fn new(client: &ycoding_store::Client, context: &Context<'_>) -> Self {
        let live = usage_activity::snapshot(client);
        let mut sessions = context
            .active
            .iter()
            .map(|id| id.as_lossless().clone())
            .collect::<BTreeSet<_>>();
        let mut anchors = live
            .requests
            .iter()
            .filter_map(|(_, anchor)| anchor.as_ref().map(anchor_key))
            .collect::<BTreeSet<_>>();
        for (session, anchor) in &live.contributors {
            sessions.insert(session.as_lossless().clone());
            anchors.extend(anchor.as_ref().map(anchor_key));
        }
        Self { sessions, anchors }
    }
    fn active(&self, data: &UsageData, member: &LosslessString) -> bool {
        self.sessions.contains(member)
            || data
                .tasks
                .get(member)
                .is_some_and(|task| active_task(&task.state))
    }
}

fn add(sum: &mut UsageCost, other: &UsageCost) -> Result<(), ycoding_store::Error> {
    sum.requests = sum
        .requests
        .checked_add(other.requests)
        .ok_or(ycoding_store::Error::Rejected("Usage count overflow"))?;
    for (total, value) in sum.tokens.iter_mut().zip(&other.tokens) {
        *total = total.checked_add(value)?;
    }
    sum.known = sum.known.checked_add(&other.known)?;
    sum.priced = sum
        .priced
        .checked_add(other.priced)
        .ok_or(ycoding_store::Error::Rejected("Usage count overflow"))?;
    sum.partial = sum
        .partial
        .checked_add(other.partial)
        .ok_or(ycoding_store::Error::Rejected("Usage count overflow"))?;
    sum.unpriced = sum
        .unpriced
        .checked_add(other.unpriced)
        .ok_or(ycoding_store::Error::Rejected("Usage count overflow"))?;
    sum.catalog |= other.catalog;
    Ok(())
}

fn add_source(
    unit: &mut UsageCostUnit,
    source: &LosslessString,
    cost: &UsageCost,
) -> Result<(), ycoding_store::Error> {
    add(&mut unit.total, cost)?;
    if source.as_str() != Some("step") {
        add(unit.helpers.entry(source.clone()).or_default(), cost)?;
    }
    Ok(())
}

fn add_unit(
    unit: &mut UsageCostUnit,
    source: &LosslessString,
    main: bool,
    cost: &UsageCost,
) -> Result<(), ycoding_store::Error> {
    add_source(unit, source, cost)?;
    add(
        if main {
            &mut unit.main
        } else {
            &mut unit.children
        },
        cost,
    )
}

fn merge(
    unit: &mut UsageCostUnit,
    own: &UsageCostUnit,
    main: bool,
) -> Result<(), ycoding_store::Error> {
    add(&mut unit.total, &own.total)?;
    add(
        if main {
            &mut unit.main
        } else {
            &mut unit.children
        },
        &own.total,
    )?;
    for (source, cost) in &own.helpers {
        add(unit.helpers.entry(source.clone()).or_default(), cost)?;
    }
    Ok(())
}

fn breakdown(cost: &UsageCost, complete: bool) -> Result<Breakdown, Error> {
    let known = if cost.priced > 0 || cost.partial > 0 {
        Some(money::Usd::new(cost.known.to_f64()?)?)
    } else {
        None
    };
    Ok(Breakdown {
        requests: NonNegativeInt::new(cost.requests)?,
        tokens: token_usage::Info {
            input: Finite::new(cost.tokens[0].to_f64()?)?,
            output: Finite::new(cost.tokens[1].to_f64()?)?,
            reasoning: Finite::new(cost.tokens[2].to_f64()?)?,
            cache: token_usage::Cache {
                read: Finite::new(cost.tokens[3].to_f64()?)?,
                write: Finite::new(cost.tokens[4].to_f64()?)?,
            },
        },
        cost: Cost {
            total: known.filter(|_| complete && cost.unpriced == 0),
            known,
            priced_requests: NonNegativeInt::new(cost.priced)?,
            partial_requests: (cost.partial > 0)
                .then(|| NonNegativeInt::new(cost.partial))
                .transpose()?,
            unpriced_requests: NonNegativeInt::new(cost.unpriced)?,
            provenance: known.map(|_| {
                CostProvenance(
                    if cost.catalog {
                        "current_catalog"
                    } else {
                        "recorded"
                    }
                    .into(),
                )
            }),
        },
    })
}

struct Parts {
    total: Breakdown,
    main: Breakdown,
    children: Breakdown,
    helpers: Vec<Helper>,
}
fn parts(unit: &UsageCostUnit, complete: bool) -> Result<Parts, Error> {
    Ok(Parts {
        total: breakdown(&unit.total, complete)?,
        main: breakdown(&unit.main, complete)?,
        children: breakdown(&unit.children, complete)?,
        helpers: unit
            .helpers
            .iter()
            .map(|(source, cost)| {
                let breakdown = breakdown(cost, complete)?;
                Ok(Helper {
                    source: Source(source.clone()),
                    requests: breakdown.requests,
                    tokens: breakdown.tokens,
                    cost: breakdown.cost,
                })
            })
            .collect::<Result<_, Error>>()?,
    })
}
