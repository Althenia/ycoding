use super::*;
use crate::{
    ui::DisplayValue,
    workspace::{
        COMPACTIONS_MOVED, INVALID_DATA, Lease, Workspace, WorkspaceError, array, check_location,
        field, integer, location_request, machine, sanitize, session_params, session_scope,
        shell_owner, text,
    },
};
use serde_json::{Value, json};

const COMPACTION_PAGE: usize = 100;

type Result<T> = std::result::Result<T, WorkspaceError>;

pub(crate) enum Output {
    Activity(Result<Activity>),
    More(Result<Activity>),
    Shell(Result<ShellOutput>),
    Changes(Result<Changes>),
    Context(Result<Context>),
    Compactions(Vec<String>, Result<Compactions>),
    ChildContext(String, Result<ChildContext>),
    DockProjects(
        crate::usage::LedgerRange,
        Result<Vec<crate::usage::ReportBar>>,
    ),
    Accounting(
        Account,
        Result<Option<Section>>,
        Option<crate::usage::Spend>,
    ),
    Bridges(Result<Vec<Section>>),
}

impl Query {
    const ACCOUNT_START: usize = 5;
    const CHILD_SLOT: usize = Self::ACCOUNT_START + Account::ALL.len();
    const PROJECT_SLOT: usize = Self::CHILD_SLOT + 1;
    const COMPACTION_SLOT: usize = Self::PROJECT_SLOT + 1;
    pub(crate) const SLOTS: usize = Self::COMPACTION_SLOT + 1;

    pub(crate) fn slot(&self) -> usize {
        match self {
            Self::Activity | Self::More(_) => 0,
            Self::Shell { .. } => 1,
            Self::Changes => 2,
            Self::Context => 3,
            Self::Bridges => 4,
            Self::Accounting(account) => Self::ACCOUNT_START + *account as usize,
            Self::ChildContext(_) => Self::CHILD_SLOT,
            Self::DockProjects(_) => Self::PROJECT_SLOT,
            Self::Compactions(_) => Self::COMPACTION_SLOT,
        }
    }
}

impl Snapshot {
    fn has_child(&self, id: &str) -> bool {
        matches!(&self.activity, Read::Ready(activity) if activity.children.iter().any(|child| child.session_id == id))
    }

    pub(crate) fn begin(&mut self, query: &Query) -> bool {
        match query {
            Query::Activity => {
                if !matches!(self.activity, Read::Ready(_)) {
                    self.activity = Read::Loading;
                }
                self.more = Read::Unavailable;
            }
            Query::More(cursor)
                if matches!(&self.activity, Read::Ready(data) if data.subagent_next.as_ref() == Some(cursor))
                    && self.more != Read::Loading =>
            {
                self.more = Read::Loading
            }
            Query::More(_) => return false,
            Query::Shell { id, cursor } => {
                if !matches!(&self.activity, Read::Ready(data) if data.shells.iter().any(|shell| &shell.id == id))
                    || cursor.is_some_and(|cursor| !matches!(&self.shell, Read::Ready(data) if &data.id == id && data.cursor == cursor && cursor < data.size)) {
                    return false;
                }
                self.shell = Read::Loading;
            }
            Query::Changes => {
                if !matches!(self.changes, Read::Ready(_)) {
                    self.changes = Read::Loading;
                }
            }
            Query::Context => {
                if !matches!(self.context, Read::Ready(_)) {
                    self.context = Read::Loading;
                }
            }
            Query::Compactions(places) => {
                if !matches!(self.context, Read::Ready(_))
                    || self.compactions.asked.is_some() && self.compactions.error.is_none()
                {
                    return false;
                }
                self.compactions.asked = Some(places.clone());
                self.compactions.error = None;
            }
            Query::ChildContext(id) => {
                if !self.has_child(id) {
                    return false;
                }
                self.child_context = Some((id.clone(), Read::Loading));
            }
            Query::DockProjects(range) => self.projects = Some((*range, Read::Loading)),
            Query::Bridges => {
                if !matches!(self.bridges, Read::Ready(_)) {
                    self.bridges = Read::Loading;
                }
            }
            Query::Accounting(_) => {}
        }
        true
    }

    pub(crate) fn finish(&mut self, output: Output) {
        match output {
            Output::Activity(result) => {
                let old = std::mem::replace(&mut self.activity, into_read(result));
                if let Some((id, _)) = &self.child_context {
                    let current = |value: &Read<Activity>| match value {
                        Read::Ready(activity) => activity
                            .children
                            .iter()
                            .find(|child| child.session_id == *id)
                            .map(|child| (child.updated, child.status.clone())),
                        _ => None,
                    };
                    if !self.has_child(id) || current(&old) != current(&self.activity) {
                        self.child_context = None;
                    }
                }
            }
            Output::ChildContext(id, result) => {
                if self
                    .child_context
                    .as_ref()
                    .is_some_and(|(active, _)| active == &id)
                    && self.has_child(&id)
                {
                    self.child_context = Some((id, into_read(result)));
                }
            }
            Output::DockProjects(range, result) => {
                if self
                    .projects
                    .as_ref()
                    .is_some_and(|(active, _)| *active == range)
                {
                    self.projects = Some((range, into_read(result)));
                }
            }
            Output::More(result) => {
                self.more = into_read(result.map(|page| {
                    if let Read::Ready(activity) = &mut self.activity {
                        for child in page.children {
                            if !activity
                                .children
                                .iter()
                                .any(|row| row.session_id == child.session_id)
                            {
                                activity.children.push(child);
                            }
                        }
                        for shell in page.shells {
                            if let Some(row) =
                                activity.shells.iter_mut().find(|row| row.id == shell.id)
                            {
                                *row = shell;
                            } else {
                                activity.shells.push(shell);
                            }
                        }
                        activity.total = page.total;
                        activity.active_total = page.active_total;
                        activity.subagent_next = page.subagent_next;
                        activity.unattributed_shell_count = page.unattributed_shell_count;
                    }
                }))
            }
            Output::Shell(result) => self.shell = into_read(result),
            Output::Changes(result) => self.changes = into_read(result),
            Output::Context(result) => {
                self.context = into_read(result.map(|mut context| {
                    if let Ok(policy) = &context.policy
                        && self
                            .latest_autonomy
                            .as_ref()
                            .is_none_or(|(revision, _)| policy.revision >= Some(*revision))
                    {
                        self.policy_pending = false;
                    }
                    if let Some((revision, state)) = &self.latest_autonomy
                        && let Ok(policy) = &mut context.policy
                        && let Err(error) = policy.project(*revision, state)
                    {
                        context.policy = Err(error.to_string());
                    }
                    context
                }));
            }
            Output::Compactions(places, result) => {
                if self.compactions.asked.is_none() {
                    return;
                }
                match (result, &mut self.context) {
                    (Err(error), _) => {
                        self.compactions.asked = Some(places);
                        self.compactions.error = Some(error.to_string());
                    }
                    (Ok(page), Read::Ready(context)) if places.is_empty() => {
                        context.compactions = Ok(page);
                        self.compactions = CompactionPages::default();
                    }
                    (Ok(page), _) => {
                        self.compactions = CompactionPages {
                            places,
                            page: Some(page),
                            ..Default::default()
                        };
                    }
                }
            }
            Output::Bridges(result) => self.bridges = into_read(result),
            Output::Accounting(account, result, _) => {
                self.accounting[account as usize].update(result)
            }
        }
    }
}

fn into_read<T>(result: Result<T>) -> Read<T> {
    match result {
        Ok(data) => Read::Ready(data),
        Err(error) => Read::Failed(error.to_string()),
    }
}

pub(crate) async fn read(
    workspace: &Workspace,
    request: &Request,
    prior: &Snapshot,
    child_ids: Vec<String>,
) -> Output {
    let id = request.owner.session.as_str();
    let lease = workspace.lease(Some(request.owner.revision), false);
    match &request.query {
        Query::Activity | Query::More(_) => {
            let cursor = match &request.query {
                Query::More(cursor) => Some(cursor.as_str()),
                _ => None,
            };
            let result = async { workspace.activity_at(&lease?, id, cursor).await }.await;
            if cursor.is_some() {
                Output::More(result)
            } else {
                Output::Activity(result)
            }
        }
        Query::Shell { id: shell, cursor } => Output::Shell(
            async {
                let activity = match &prior.activity {
                    Read::Ready(activity) => activity,
                    _ => return Err(INVALID_DATA),
                };
                let child = activity
                    .shells
                    .iter()
                    .find(|row| &row.id == shell)
                    .ok_or(INVALID_DATA)?;
                let prior = match &prior.shell {
                    Read::Ready(output) if cursor.is_some() => Some(output),
                    _ => None,
                };
                shell_output(workspace, &lease?, &child.owner_session_id, shell, prior).await
            }
            .await,
        ),
        Query::Changes => Output::Changes(
            async {
                let data = session_data(
                    workspace,
                    &lease?,
                    id,
                    "session.capturedInputs",
                    json!({"limit":50}),
                )
                .await?;
                captured(&data)
            }
            .await,
        ),
        Query::Context => Output::Context(async { context(workspace, &lease?, id).await }.await),
        Query::Compactions(places) => match lease {
            Err(error) => Output::Compactions(places.clone(), Err(error)),
            Ok(lease) => {
                let page = compaction_page(workspace, &lease, id, places.last()).await;
                if !places.is_empty() && page == Err(COMPACTIONS_MOVED) {
                    Output::Compactions(vec![], compaction_page(workspace, &lease, id, None).await)
                } else {
                    Output::Compactions(places.clone(), page)
                }
            }
        },
        Query::ChildContext(child) => Output::ChildContext(
            child.clone(),
            async {
                if prior.owner != request.owner || !prior.has_child(child) {
                    return Err(INVALID_DATA);
                }
                let (session, page) = workspace
                    .transcript_head(&lease?, child, None, None)
                    .await?;
                if session.item.id != *child
                    || session.item.parent_id.as_deref() != Some(id)
                    || page.session != *child
                {
                    return Err(INVALID_DATA);
                }
                let report = context_report(page.messages.as_slice())?;
                let cache = step_cache(page.messages.as_slice());
                let cost =
                    crate::usage::read_session_spend(workspace, request.owner.revision, child)
                        .await
                        .ok();
                Ok(ChildContext {
                    report,
                    cache,
                    cost,
                })
            }
            .await,
        ),
        Query::DockProjects(range) => Output::DockProjects(
            *range,
            async {
                let query = crate::usage::Query {
                    view: crate::usage::View::Projects,
                    days: Some(match range {
                        crate::usage::LedgerRange::Days7 => 7,
                        crate::usage::LedgerRange::Weeks4 => 28,
                    }),
                    ..Default::default()
                };
                let report =
                    crate::usage::read(workspace, request.owner.revision, None, &query, false)
                        .await?;
                Ok(report
                    .value
                    .bars
                    .into_iter()
                    .filter(|row| {
                        row.key
                            .as_deref()
                            .is_some_and(|key| !key.is_empty() && key != "global")
                    })
                    .collect())
            }
            .await,
        ),
        Query::Accounting(account) => {
            let mut spend = None;
            let result = async {
                let lease = lease?;
                match account {
                    Account::Session => {
                        let data = session_data(
                            workspace,
                            &lease,
                            id,
                            "session.usage",
                            json!({"scope":"session"}),
                        )
                        .await?;
                        if !matches!(data["scope"].as_str(), None | Some("session")) {
                            return Err(INVALID_DATA);
                        }
                        spend = Some(crate::usage::session_spend(&data));
                        Ok(Some(Section::usage(Ok(data))))
                    }
                    Account::Recursive => {
                        let data = session_data(
                            workspace,
                            &lease,
                            id,
                            "session.usage",
                            json!({"scope":"subtree"}),
                        )
                        .await?;
                        match data["scope"].as_str() {
                            Some("family" | "subtree") => Ok(Some(Section::usage(Ok(data)))),
                            None | Some("session") => Ok(None),
                            _ => Err(INVALID_DATA),
                        }
                    }
                    Account::Children if child_ids.is_empty() => Ok(None),
                    Account::Children => child_costs(workspace, &lease, id, &child_ids)
                        .await
                        .map(Some),
                }
            }
            .await;
            Output::Accounting(*account, result, spend)
        }
        Query::Bridges => Output::Bridges(
            async {
                let lease = lease?;
                let (dots, remote) = futures_util::join!(
                    workspace.read(&lease, "dots.get", machine(), json!({})),
                    workspace.read(&lease, "remote.get", machine(), json!({})),
                );
                let dots = dots.and_then(|response| Ok(field(&response, "data")?.clone()));
                let state = |label, value: Result<&Value>, key| Section {
                    label,
                    data: value
                        .and_then(|value| text(field(value, key)?, "state"))
                        .map(|state| DisplayValue::Text(state.to_owned()))
                        .map_err(|error| error.to_string()),
                };
                Ok(vec![
                    state(
                        "Dots connection",
                        dots.as_ref().map_err(Clone::clone),
                        "connection",
                    ),
                    state(
                        "Computer attachment",
                        dots.as_ref().map_err(Clone::clone),
                        "computer",
                    ),
                    state(
                        "Remote Session relay",
                        remote.as_ref().map_err(Clone::clone),
                        "data",
                    ),
                ])
            }
            .await,
        ),
    }
}

async fn session_data(
    workspace: &Workspace,
    lease: &Lease,
    id: &str,
    op: &'static str,
    query: Value,
) -> Result<Value> {
    let mut input = session_params(id);
    if !query.is_null() {
        input["query"] = query;
    }
    let result = workspace.read(lease, op, session_scope(id), input).await?;
    field(&result, "data").cloned()
}

pub(super) fn todos(value: &Value) -> Result<Vec<Todo>> {
    array(value)?
        .iter()
        .map(|task| {
            Ok(Todo {
                status: text(task, "status")?.to_owned(),
                content: text(task, "content")?.to_owned(),
            })
        })
        .collect()
}

async fn compaction_page(
    workspace: &Workspace,
    lease: &Lease,
    id: &str,
    before: Option<&String>,
) -> Result<Compactions> {
    let mut query = Value::Null;
    if lease.client.has_matching_contract() {
        query = json!({"limit":COMPACTION_PAGE});
        if let Some(before) = before {
            query["before"] = json!(before);
        } else {
            query["original"] = json!(true);
        }
    }
    let data = session_data(workspace, lease, id, "session.compaction.list", query).await?;
    compactions(&data)
}

pub(super) fn compactions(value: &Value) -> Result<Compactions> {
    let count = |key: &str| value[key].as_u64().unwrap_or_default();
    let jobs = array(field(value, "data")?)?
        .iter()
        .map(|job| {
            Ok(Compaction {
                trigger: text(job, "trigger")?.to_owned(),
                status: text(job, "status")?.to_owned(),
                code: job["code"]
                    .as_str()
                    .filter(|code| !code.is_empty())
                    .map(str::to_owned),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Compactions {
        jobs,
        older: value["older"].as_str().map(str::to_owned),
        completed: count("completedCount"),
        completed_elsewhere: count("completedBefore"),
        original: ycoding_client::wording::original_history(&value["original"]),
    })
}

pub(super) fn usage_label(usage: &Result<Value>) -> &'static str {
    match usage.as_ref().map(|data| data["scope"].as_str()) {
        Ok(Some("family")) => "Family usage",
        Ok(Some("subtree")) => "Subtree usage",
        _ => "Session usage",
    }
}

fn table(rows: impl IntoIterator<Item = Vec<String>>) -> DisplayValue {
    DisplayValue::List(
        rows.into_iter()
            .map(|cells| DisplayValue::List(cells.into_iter().map(DisplayValue::Text).collect()))
            .collect(),
    )
}

impl Section {
    pub(crate) fn usage(result: Result<Value>) -> Self {
        Section {
            label: usage_label(&result),
            data: result
                .map(|summary| {
                    table(crate::usage::scope_usage(&summary).into_iter().filter_map(
                        |(label, value)| match label {
                            "Tokens" => Some(vec![
                                "Reported tokens".to_owned(),
                                value.strip_prefix('≥').map_or_else(
                                    || value.clone(),
                                    |count| format!("at least {count}"),
                                ),
                            ]),
                            "Recorded cost" => Some(vec![label.to_owned(), value]),
                            "Prices" => Some(vec!["Pricing".to_owned(), value]),
                            _ => None,
                        },
                    ))
                })
                .map_err(|error| error.to_string()),
        }
    }
}

async fn child_costs(
    workspace: &Workspace,
    lease: &Lease,
    id: &str,
    child_ids: &[String],
) -> Result<Section> {
    let mut rows = Vec::new();
    for ids in child_ids.chunks(100) {
        let data = session_data(
            workspace,
            lease,
            id,
            "session.taskCosts",
            json!({"sessionIDs":ids}),
        )
        .await?;
        let mut remaining = ids
            .iter()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        for task in array(field(&data, "tasks")?)? {
            let session = text(task, "sessionID")?;
            if !remaining.remove(session) {
                return Err(INVALID_DATA);
            }
            let mut lines = crate::usage::unit_cost_lines(task).into_iter();
            let cost = lines
                .next()
                .map(|line| line.strip_prefix("Total ").unwrap_or(&line).to_owned())
                .unwrap_or_else(|| ycoding_client::wording::NO_RECORDED_COST.into());
            rows.push(vec![
                session.to_owned(),
                cost,
                lines.collect::<Vec<_>>().join(" · "),
            ]);
        }
        if !remaining.is_empty() {
            return Err(INVALID_DATA);
        }
        text(&data, "history")?;
    }
    Ok(Section {
        label: "Child task costs",
        data: Ok(table(rows)),
    })
}

async fn context(workspace: &Workspace, lease: &Lease, id: &str) -> Result<Context> {
    let load = |op| session_data(workspace, lease, id, op, Value::Null);
    let (todo_list, compaction_list, guardrails, policy, defaults) = futures_util::join!(
        load("session.todo.list"),
        compaction_page(workspace, lease, id, None),
        load("session.guardrail.status"),
        load("session.autonomy.get"),
        crate::application::autonomy_defaults(workspace, lease),
    );
    Ok(Context {
        completes_goal: lease.client.has_matching_contract(),
        tasks: todo_list
            .and_then(|value| todos(&value))
            .map_err(|error| error.to_string()),
        compactions: compaction_list.map_err(|error| error.to_string()),
        defaults: defaults.map_err(|error| error.to_string()),
        policy: policy
            .and_then(|value| SessionPolicy::reported(&value))
            .map_err(|error| error.to_string()),
        guardrails: guardrails
            .map(|data| GuardrailHistory::reported(&sanitize(&data)))
            .map_err(|error| error.to_string()),
    })
}

fn unfinished(message: &Value) -> bool {
    message["time"]["created"].is_number()
        && message["time"]["completed"].is_null()
        && message["error"].is_null()
}

fn context_used(message: &Value) -> Option<u64> {
    integer(&message["metadata"], "ycoding.contextUsed")
        .or_else(|_| integer(&message["diagnostics"], "contextUsed"))
        .ok()
}

pub(crate) fn context_report(items: &[Value]) -> Result<Option<ContextReport>> {
    for (index, message) in items.iter().enumerate().rev() {
        if text(message, "type")? != "assistant" {
            continue;
        }
        let diagnostics = &message["diagnostics"];
        let Some(limit) = integer(diagnostics, "contextLimit")
            .ok()
            .filter(|limit| *limit > 0)
        else {
            continue;
        };
        let reported = context_used(message);
        let used = match reported {
            Some(used) => used,
            None if unfinished(message) => continue,
            None => {
                let Some(tokens) = message.get("tokens") else {
                    continue;
                };
                let cache = field(tokens, "cache")?;
                [
                    integer(tokens, "input")?,
                    integer(tokens, "output")?,
                    integer(tokens, "reasoning")?,
                    integer(cache, "read")?,
                    integer(cache, "write")?,
                ]
                .into_iter()
                .fold(0u64, u64::saturating_add)
            }
        };
        if used == 0 && reported.is_none() {
            continue;
        }
        let model_id = text(field(message, "model")?, "id")?;
        let provider = text(field(message, "model")?, "providerID")?;
        if items[index + 1..].iter().any(|entry| {
            entry["type"] == "assistant"
                && !unfinished(entry)
                && entry["diagnostics"].is_object()
                && entry["diagnostics"]["contextLimit"].is_null()
                && (entry["model"]["id"] != model_id || entry["model"]["providerID"] != provider)
        }) {
            return Ok(None);
        }
        let stale = if items[index + 1..].iter().any(|entry| {
            entry["type"] == "compaction"
                && matches!(
                    entry.get("status").and_then(Value::as_str),
                    None | Some("completed")
                )
        }) {
            Some("The conversation was compacted after the last report.")
        } else if items[index + 1..].iter().any(|entry| {
            entry["type"] == "assistant"
                && (entry["model"]["id"] != model_id || entry["model"]["providerID"] != provider)
        }) {
            Some("The model changed after the last report.")
        } else if items[index + 1..]
            .iter()
            .any(|entry| entry["type"] == "assistant" && !unfinished(entry))
        {
            Some("The latest response did not report context usage.")
        } else {
            None
        };
        let mut breakdown = Vec::new();
        if let Some(data) = diagnostics.get("contextBreakdown") {
            for (label, key) in [
                ("System", "system"),
                ("Tools", "tools"),
                ("User", "user"),
                ("Assistant", "assistant"),
                ("Reasoning", "reasoning"),
                ("Tool calls", "toolCalls"),
                ("Other", "other"),
            ] {
                breakdown.push((label, integer(data, key)?));
            }
        }
        return Ok(Some(ContextReport {
            used,
            estimated_window: reported.is_none(),
            limit,
            breakdown,
            retained_messages: items.len(),
            model: model_id.into(),
            provider: provider.into(),
            variant: message["model"]["variant"]
                .as_str()
                .filter(|value| !value.is_empty() && value.len() <= 1024)
                .map(str::to_owned),
            stale,
            history: context_history(items),
        }));
    }
    Ok(None)
}

const CONTEXT_HISTORY_POINTS: usize = 240;

fn context_history(items: &[Value]) -> Vec<ContextPoint> {
    let mut points = Vec::new();
    let mut compacted = false;
    let mut previous: Option<(&Value, Option<u64>)> = None;
    for item in items {
        if item["type"] == "compaction" {
            if item["status"] == "completed" {
                let metrics = &item["metrics"];
                let compaction_tokens = metrics["inputTokens"]
                    .as_u64()
                    .zip(metrics["retainedTokens"].as_u64());
                points.push(ContextPoint {
                    step: points.len() + 1,
                    used: compaction_tokens.map(|(_, after)| after),
                    limit: previous.and_then(|(_, limit)| limit),
                    time: item["time"]["completed"].as_u64(),
                    marker: Some("Compaction"),
                    compaction_tokens,
                    job_id: item["jobID"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned),
                });
                compacted = false;
            } else if item.get("status").is_none() {
                compacted = true;
            }
            continue;
        }
        let completed = item["time"]["completed"].as_u64();
        if item["type"] != "assistant" || completed.is_none() {
            continue;
        }
        let diagnostics = &item["diagnostics"];
        let limit = diagnostics["contextLimit"]
            .as_u64()
            .filter(|limit| *limit > 0);
        let used = context_used(item).filter(|_| limit.is_some());
        let model = &item["model"];
        let marker = match previous {
            _ if compacted => Some("Compaction"),
            Some((prior, _))
                if prior["id"] != model["id"] || prior["providerID"] != model["providerID"] =>
            {
                Some("Model changed")
            }
            Some((_, Some(prior))) if limit.is_some_and(|limit| limit != prior) => {
                Some("Limit changed")
            }
            _ => None,
        };
        compacted = false;
        previous = Some((model, limit.or(previous.and_then(|(_, prior)| prior))));
        points.push(ContextPoint {
            step: points.len() + 1,
            used,
            limit,
            time: completed,
            marker,
            compaction_tokens: None,
            job_id: None,
        });
    }
    let older = points.len().saturating_sub(CONTEXT_HISTORY_POINTS);
    points.split_off(older)
}

pub(crate) fn step_cache(items: &[Value]) -> Option<StepCache> {
    let message = items
        .iter()
        .rev()
        .find(|message| message["type"] == "assistant")?;
    if unfinished(message) {
        return None;
    }
    let tokens = &message["tokens"];
    let cache = &tokens["cache"];
    let uncached_input = integer(tokens, "input").ok()?;
    let cache_read = integer(cache, "read").ok()?;
    let cache_write = integer(cache, "write").ok()?;
    let eligible = u128::from(uncached_input) + u128::from(cache_read) + u128::from(cache_write);
    let diagnostics = &message["diagnostics"]["providerCache"];
    let limit = integer(&message["diagnostics"], "contextLimit")
        .ok()
        .filter(|limit| *limit > 0);
    let read_reported = diagnostics["readReported"]
        .as_bool()
        .unwrap_or(cache_read > 0)
        && limit.is_none_or(|limit| cache_read <= limit)
        && context_used(message).is_none_or(|used| cache_read <= used);
    let output = integer(tokens, "output").ok()?;
    let reasoning = integer(tokens, "reasoning").ok()?;
    let write_reported = diagnostics["writeReported"]
        .as_bool()
        .unwrap_or(cache_write > 0);
    if eligible == 0 && output == 0 && reasoning == 0 && !read_reported && !write_reported {
        return None;
    }
    Some(StepCache {
        uncached_input,
        output,
        reasoning,
        cache_read,
        cache_write,
        read_reported,
        write_reported,
        hit_tenths: (read_reported && eligible > 0)
            .then(|| ((u128::from(cache_read) * 1000 + eligible / 2) / eligible) as u16),
    })
}

fn captured(data: &Value) -> Result<Changes> {
    let mut turns = Vec::<Turn>::new();
    for entry in array(field(data, "data")?)? {
        let id = text(entry, "id")?;
        let kind = text(entry, "type")?;
        if !id.starts_with("msg_") || !matches!(kind, "user" | "synthetic" | "assistant") {
            return Err(INVALID_DATA);
        }
        if kind == "user" || turns.is_empty() {
            turns.push(Turn {
                id: id.into(),
                kind: kind.into(),
                files: Vec::new(),
            });
        }
        let Some(turn) = turns.last_mut() else {
            return Err(INVALID_DATA);
        };
        if let Some(parts) = entry.get("content") {
            for part in array(parts)? {
                let Some(files) = part["state"]["structured"].get("files") else {
                    continue;
                };
                for file in array(files)? {
                    let patch = text(file, "patch")?;
                    let path = file["file"]
                        .as_str()
                        .filter(|path| !path.is_empty())
                        .or_else(|| {
                            patch.lines().find_map(|line| {
                                line.strip_prefix("+++ b/")
                                    .or_else(|| line.strip_prefix("--- a/"))
                            })
                        });
                    if let Some(path) = path {
                        let hunks = patch.lines().skip_while(|line| !line.starts_with("@@"));
                        turn.files.push(FileChange {
                            latest_only: false,
                            path: path.into(),
                            patch: patch.into(),
                            additions: hunks.clone().filter(|line| line.starts_with('+')).count()
                                as u64,
                            deletions: hunks.filter(|line| line.starts_with('-')).count() as u64,
                        });
                    }
                }
            }
        }
    }
    Ok(Changes {
        turns,
        partial: data.get("next").is_some_and(|next| !next.is_null()),
    })
}

async fn shell_output(
    workspace: &Workspace,
    lease: &Lease,
    owner: &str,
    id: &str,
    prior: Option<&ShellOutput>,
) -> Result<ShellOutput> {
    let session = workspace.session_at(lease, owner).await?;
    let directory = &session.item.directory;
    let workspace_id = session.workspace_id.as_deref();
    if session.standalone || directory.is_empty() {
        return Err(INVALID_DATA);
    }
    let (scope, mut query) = location_request(directory, workspace_id);
    let item = workspace
        .read(
            lease,
            "shell.get",
            scope.clone(),
            json!({"params":{"id":id},"query":query}),
        )
        .await?;
    check_location(&item, directory, workspace_id)?;
    let item = field(&item, "data")?;
    if text(item, "id")? != id || shell_owner(item) != Some(owner) {
        return Err(INVALID_DATA);
    }
    query["limit"] = json!(64 * 1024);
    if let Some(prior) = prior {
        query["cursor"] = json!(prior.cursor);
    }
    let page = workspace
        .read(
            lease,
            "shell.output",
            scope,
            json!({"params":{"id":id},"query":query}),
        )
        .await?;
    check_location(&page, directory, workspace_id)?;
    let data = field(&page, "data")?;
    let cursor = integer(data, "cursor")?;
    let size = integer(data, "size")?;
    if cursor > size || prior.is_some_and(|prior| cursor < prior.cursor) {
        return Err(INVALID_DATA);
    }
    let mut output = prior.map_or_else(String::new, |prior| prior.output.clone());
    output.push_str(text(data, "output")?);
    let time = field(item, "time")?;
    Ok(ShellOutput {
        id: id.into(),
        owner: owner.into(),
        command: text(item, "command")?.into(),
        directory: text(item, "cwd")?.into(),
        status: text(item, "status")?.into(),
        pid: item["pid"].as_u64(),
        exit: item["exit"].as_u64(),
        started: integer(time, "started")?,
        completed: time["completed"].as_u64(),
        output,
        cursor,
        size,
        truncated: field(data, "truncated")?.as_bool().ok_or(INVALID_DATA)?,
    })
}
