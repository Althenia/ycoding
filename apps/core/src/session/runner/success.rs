use super::{Local, Services, answer, planning};
use crate::session::{
    analysis,
    autonomy::verification,
    completion::Receipt,
    history, key, pending,
    prompt_cache::sha256,
    recall::{Context, lessons::Access},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
    time::{Duration, Instant},
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, parse_json, schema::NonNegativeInt,
    session, session_message as msg, stringify_json, usage_anchor,
};
use ycoding_store::{
    Error, KeyPart, Snapshot, Write,
    resources::{self, ConsentTable, KvTable, VERIFIED_WINDOW},
    session::{AdmissionReceiptTable, Document, MessageTable, SessionTable},
    tuple_key,
};

const CAP: usize = 64;
const DAY: i64 = 86_400_000;
const TTL: i64 = 30 * DAY;
const PUBLISH_WITHIN: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stack {
    Cargo,
    Bun,
}

#[derive(Default)]
pub(super) struct Detector {
    draft: Option<Draft>,
    started: bool,
    disqualified: bool,
}

struct Draft {
    input: msg::Id,
    agent: Option<LosslessString>,
    route: Option<String>,
    checks: BTreeSet<String>,
    observed: BTreeSet<String>,
    steps: u32,
    actions: u32,
    passed: u32,
    lookups: u32,
    history_calls: u32,
    reused_fact: bool,
    verified_at: Option<msg::Id>,
    final_message: Option<msg::Id>,
    start: i64,
    stack: Stack,
}

fn stack(command: &str) -> Option<Stack> {
    if command.len() > 1024
        || !command
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" _-.:/=".contains(&b))
    {
        return None;
    }
    let mut parts = command.split_ascii_whitespace();
    let stack = match (parts.next(), parts.next()) {
        (Some("cargo"), Some("test")) => Stack::Cargo,
        (Some("bun"), Some("test")) => Stack::Bun,
        _ => return None,
    };
    if parts.any(|arg| {
        matches!(
            arg.split('=').next(),
            Some(
                "--no-run"
                    | "--dry-run"
                    | "--list"
                    | "--help"
                    | "--version"
                    | "-V"
                    | "-h"
                    | "--skip"
                    | "--ignored"
                    | "--ignore"
                    | "--only"
                    | "--todo"
                    | "--watch"
                    | "--rerun-each"
                    | "--pass-with-no-tests"
                    | "--config"
                    | "--manifest-path"
                    | "--target-dir"
                    | "--preload"
                    | "-r"
                    | "--eval"
                    | "-e"
            )
        )
    }) {
        return None;
    }
    Some(stack)
}

fn verified_suite(command: &str, output: &str) -> Option<(Stack, u32)> {
    let suite = stack(command)?;
    let counts = answer::parse_counts(output)?;
    let total = u32::try_from(counts.passed).ok()?;
    if total == 0 || counts.skipped != 0 {
        return None;
    }
    let mut lines = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    if lines.clone().any(|line| {
        line.starts_with("error:") || line.ends_with(" FAILED") || line.starts_with("(fail)")
    }) {
        return None;
    }
    match suite {
        Stack::Cargo => {
            let expected = command
                .split_ascii_whitespace()
                .take_while(|arg| *arg != "--")
                .filter(|arg| {
                    matches!(
                        arg.split('=').next(),
                        Some("--test" | "--lib" | "--bin" | "--example" | "--bench" | "--doc")
                    )
                })
                .count();
            let mut running = None;
            let mut finished = 0;
            let mut passed = 0u32;
            for line in lines {
                if let Some(header) = line.strip_prefix("running ") {
                    let (n, unit) = header.split_once(' ')?;
                    if running.is_some() || !matches!(unit, "test" | "tests") {
                        return None;
                    }
                    running = Some(n.parse::<u32>().ok()?);
                } else if line.starts_with("test result: ") {
                    let n = running.take()?;
                    let (before, elapsed) = line.split_once("; finished in ")?;
                    let seconds = elapsed.strip_suffix('s')?.parse::<f64>().ok()?;
                    if n == 0
                        || !seconds.is_finite()
                        || seconds < 0.0
                        || answer::parse_counts(before)?.passed != n as usize
                        || !before.ends_with(" filtered out")
                    {
                        return None;
                    }
                    passed = passed.checked_add(n)?;
                    finished += 1;
                } else if line.starts_with("bun test ")
                    || line.starts_with("Ran ")
                    || line.ends_with(" fail")
                {
                    return None;
                }
            }
            if running.is_some() || passed != total || finished != expected.max(1) {
                return None;
            }
        }
        Stack::Bun => {
            if !lines.clone().next()?.starts_with("bun test v")
                || lines
                    .clone()
                    .filter(|line| line.starts_with("(pass) "))
                    .count()
                    != counts.passed
                || lines.clone().filter(|line| line.ends_with(" pass")).count() != 1
                || lines.clone().filter(|line| line.ends_with(" fail")).count() != 1
                || lines
                    .clone()
                    .filter(|line| line.starts_with("Ran "))
                    .count()
                    != 1
                || lines
                    .clone()
                    .any(|line| line.starts_with("test result:") || line.starts_with("running "))
            {
                return None;
            }
            let (ran, rest) = lines.next_back()?.strip_prefix("Ran ")?.split_once(' ')?;
            let (unit, files) = rest.split_once(" across ")?;
            let (number, end) = files.split_once(' ')?;
            if ran.parse::<u32>().ok()? != total
                || !matches!(unit, "test" | "tests")
                || number.parse::<u32>().ok()? == 0
                || !matches!(end.split_once(" [")?.0, "file." | "files.")
                || !end.ends_with("s]")
            {
                return None;
            }
        }
    }
    Some((suite, total))
}

fn text<'a>(value: &'a JsonValue, field: &str) -> Option<&'a str> {
    match verification::field(value, field)? {
        JsonValue::String(s) => s.as_str(),
        _ => None,
    }
}

fn reused_fact(call: &JsonValue) -> Option<bool> {
    let receipt = verification::field(call, "structured")?;
    if text(receipt, "action")? != "history" {
        return None;
    }
    if text(receipt, "stop") == Some("budget") {
        return Some(false);
    }
    match (
        text(receipt, "lookup")?,
        verification::field(receipt, "found")?,
    ) {
        ("scan", JsonValue::Bool(_)) | ("reused", JsonValue::Bool(false)) => return Some(false),
        ("reused", JsonValue::Bool(true)) => {}
        _ => return None,
    }
    text(receipt, "messageID")?;
    let number = |key| NonNegativeInt::decode(verification::field(receipt, key)?).ok();
    let start = number("offset")?;
    let total = number("total")?;
    match verification::field(receipt, "next") {
        Some(next) => {
            let end = NonNegativeInt::decode(next).ok()?;
            (start < end && end < total).then_some(true)
        }
        None => (start <= total).then_some(start < total),
    }
}

impl Draft {
    fn new(user: &msg::User) -> Option<Self> {
        let metadata = user.metadata.as_ref()?;
        if pending::input_origin(Some(metadata)) != Some("direct")
            || [
                "sharedContext",
                "expandedCommand",
                "coordination",
                "meeting",
                "voice",
            ]
            .iter()
            .any(|k| metadata.get(&(*k).into()).is_some())
            || user.agents.as_ref().is_some_and(|a| !a.is_empty())
            || user.files.as_ref().is_some_and(|a| !a.is_empty())
        {
            return None;
        }
        let task = user.text.as_str()?.trim();
        if task.len() > 4096
            || !matches!(
                planning::read(task),
                planning::Reading::Clear(planning::Purpose::Check)
            ) && !task.starts_with("Run `")
                && !task.starts_with("run `")
        {
            return None;
        }
        let required = verification::required_checks(task);
        let suite = stack(required.first()?)?;
        if required.len() > 8 || required.iter().any(|s| stack(s) != Some(suite)) {
            return None;
        }
        let checks = required
            .iter()
            .map(|cmd| sha256(cmd))
            .collect::<BTreeSet<_>>();
        if checks.len() != required.len() {
            return None;
        }
        Some(Self {
            input: user.id.clone(),
            agent: None,
            route: None,
            checks,
            observed: BTreeSet::new(),
            steps: 0,
            actions: 0,
            passed: 0,
            lookups: 0,
            history_calls: 0,
            reused_fact: false,
            verified_at: None,
            final_message: None,
            start: user.time.created.epoch_millis(),
            stack: suite,
        })
    }

    fn family(&self, repository: &str, agent: &LosslessString, route: &str) -> Option<String> {
        Some(sha256(&format!(
            "local-check/v1\0{}\0{}\0{}\0{:?}\0{}\0{}\0{}\0{}",
            repository,
            agent.as_str()?,
            route,
            self.stack,
            self.checks.len(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            env!("CARGO_PKG_VERSION")
        )))
    }

    fn proof(&self) -> String {
        sha256(&self.checks.iter().map(String::as_str).collect::<String>())
    }

    fn observe(&mut self, assistant: &msg::Assistant) -> Option<()> {
        if assistant.agent.as_str() == Some(analysis::AGENT)
            || assistant.retry.is_some()
            || assistant.reroutes.as_ref().is_some_and(|v| !v.is_empty())
            || assistant.error.is_some()
            || assistant.time.completed.is_none()
            || assistant.rating == Some(msg::Rating::Down)
            || self.steps >= 64
        {
            return None;
        }
        let route = sha256(&stringify_json(&assistant.model.encode()));
        if self.agent.get_or_insert_with(|| assistant.agent.clone()) != &assistant.agent
            || self.route.get_or_insert_with(|| route.clone()) != &route
        {
            return None;
        }
        self.steps += 1;
        self.final_message = Some(assistant.id.clone());
        for part in &assistant.content {
            let msg::AssistantContent::Tool(tool) = part else {
                continue;
            };
            if tool.executed == Some(true) || !matches!(tool.state, msg::ToolState::Completed(_)) {
                return None;
            }
            let calls = verification::calls(&tool.encode());
            if calls.is_empty() || calls.len() > 64 {
                return None;
            }
            for call in &calls {
                if self.actions >= 256
                    || text(call, "status") != Some("completed")
                    || verification::field(call, "executed") == Some(&JsonValue::Bool(true))
                {
                    return None;
                }
                self.actions += 1;
                match text(call, "name")? {
                    "shell" => {
                        let command = text(verification::field(call, "input")?, "command")?;
                        let digest = sha256(
                            &command
                                .split_ascii_whitespace()
                                .collect::<Vec<_>>()
                                .join(" "),
                        );
                        if !verification::passed(call)
                            || !self.checks.contains(&digest)
                            || !self.observed.insert(digest)
                        {
                            return None;
                        }
                        let (stack, n) = verified_suite(command, answer::output(call)?)?;
                        if stack != self.stack {
                            return None;
                        }
                        self.passed = self.passed.checked_add(n)?;
                        self.verified_at = Some(assistant.id.clone());
                    }
                    "read" | "grep" | "glob" => self.lookups += 1,
                    "session_control" => match text(verification::field(call, "input")?, "action")?
                    {
                        "history" => {
                            if let Some(reused) = reused_fact(call) {
                                self.history_calls += 1;
                                self.reused_fact |= reused;
                            }
                        }
                        "get" | "todos" => {}
                        _ => return None,
                    },
                    "task_complete" | "todowrite" => {}
                    _ => return None,
                }
            }
        }
        Some(())
    }
}

impl Detector {
    pub(super) fn observe(&mut self, message: &msg::Info) {
        if self.disqualified {
            return;
        }
        match message {
            msg::Info::User(user) if !self.started => {
                self.started = true;
                self.draft = Draft::new(user);
            }
            msg::Info::Assistant(assistant) => {
                if self
                    .draft
                    .as_mut()
                    .and_then(|d| d.observe(assistant))
                    .is_none()
                {
                    self.disqualified = true;
                }
            }
            msg::Info::ModelSelected(_) | msg::Info::AgentSelected(_) if !self.started => return,
            msg::Info::Skill(_) | msg::Info::System(_) => return,
            _ => self.disqualified = true,
        }
        if self.disqualified {
            self.draft = None;
        }
    }

    pub(super) async fn prepare(
        self,
        services: &Services,
        recall: &Context,
        id: &session::Id,
        plan: Option<Plan>,
    ) -> Option<Prepared> {
        let draft = self.draft?;
        let agent = draft.agent.clone()?;
        let final_message = draft.final_message.clone()?;
        let owner = services.store.get_async(id).await.ok()??;
        if self.disqualified
            || owner.location != services.location
            || owner.parent_id.is_some()
            || owner.fork.is_some()
            || owner.origin.is_some()
            || owner.revert.is_some()
            || owner.time.archived.is_some()
            || owner.time.removed.is_some()
        {
            return None;
        }
        let access = Access::open(
            &services.store,
            &recall.memory,
            &recall.permissions,
            services.configuration.as_ref()?,
            &owner,
            &agent,
        )
        .await?;
        let repository = sha256(access.scope().repository);
        let anchor = usage_anchor::Ref {
            session_id: id.clone(),
            input_id: draft.input.clone(),
        };
        let progress = services
            .store
            .history_progress(&anchor, &agent)
            .await
            .ok()?;
        let verified = draft.observed == draft.checks
            && draft.passed > 0
            && draft
                .verified_at
                .as_ref()
                .is_some_and(|at| at != &final_message);
        let family = draft.family(&repository, &agent, draft.route.as_ref()?)?;
        let proof = draft.proof();
        let history = progress.map(|p| History::observed(p, &draft));
        let strategy = plan
            .filter(|p| p.input == draft.input && p.family == family && p.proof == proof)
            .map(|plan| Strategy {
                revision: Revision::ReceiptFirstV1,
                reference: plan.reference,
                sent: false,
                followed: history.and_then(|h| h.reused_fact),
            });
        Some(Prepared {
            input: draft.input,
            final_message,
            agent,
            project: owner.project_id.as_lossless().clone(),
            started: draft.start,
            at: Instant::now(),
            record: Record {
                repository,
                family,
                proof,
                owner: owner_key(id.as_lossless()),
                event: String::new(),
                time: 0,
                verified,
                actions: draft.actions,
                lookups: draft.lookups,
                steps: draft.steps,
                tests: draft.passed,
                history,
                strategy,
                duration: 0,
            },
        })
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    attempts: u32,
    scans: u32,
    reuses: u32,
    ranges: u32,
    facts: u32,
    bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reused_fact: Option<bool>,
}

impl History {
    fn observed(p: history::Progress, draft: &Draft) -> Self {
        Self {
            attempts: p.attempts,
            scans: p.scans,
            reuses: p.reuses,
            ranges: p.missing_ranges,
            facts: p.facts,
            bytes: p.bytes,
            reused_fact: (p.revalidations == 0
                && p.omitted == 0
                && p.attempts == draft.history_calls)
                .then_some(draft.reused_fact && p.reuses > 0 && p.scans > 0 && p.facts > 0),
        }
    }
}

fn owner_key(id: &LosslessString) -> String {
    sha256(&format!(
        "verified-owner/v1:{}",
        stringify_json(&JsonValue::String(id.clone()))
    ))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    repository: String,
    family: String,
    proof: String,
    owner: String,
    event: String,
    time: i64,
    verified: bool,
    actions: u32,
    lookups: u32,
    steps: u32,
    tests: u32,
    history: Option<History>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    strategy: Option<Strategy>,
    duration: i64,
}

impl Record {
    fn supports_receipt_first(&self) -> bool {
        self.verified && self.history.is_some_and(|h| h.reused_fact == Some(true))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Revision {
    ReceiptFirstV1,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Strategy {
    revision: Revision,
    reference: String,
    sent: bool,
    followed: Option<bool>,
}

pub(super) struct Plan {
    input: msg::Id,
    family: String,
    proof: String,
    reference: String,
}

pub(super) async fn admit(
    local: &Local,
    owner: &session::Info,
    agent: &LosslessString,
    model: &ycoding_schema::model::Ref,
    user: &msg::User,
) -> bool {
    let Some(draft) = Draft::new(user) else {
        return false;
    };
    let services = &local.0.services;
    if local.0.harness.get().is_none()
        || local.0.standalone.is_some()
        || agent.as_str() == Some(analysis::AGENT)
        || owner.location != services.location
        || owner.parent_id.is_some()
        || owner.fork.is_some()
        || owner.origin.is_some()
        || owner.revert.is_some()
        || owner.time.removed.is_some()
        || owner.time.archived.is_some()
        || services
            .analysis
            .as_ref()
            .is_some_and(|a| a.contains(&owner.id))
    {
        return false;
    }
    let Some(run) = local
        .0
        .harness_runs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&owner.id)
        .cloned()
    else {
        return false;
    };
    let (Some(recall), Some(configuration)) = (&local.0.recall, &services.configuration) else {
        return false;
    };
    let Some(access) = Access::open(
        &services.store,
        &recall.memory,
        &recall.permissions,
        configuration,
        owner,
        agent,
    )
    .await
    else {
        return false;
    };
    let repository = sha256(access.scope().repository);
    let route = sha256(&stringify_json(&model.encode()));
    let Some(family) = draft.family(&repository, agent, &route) else {
        return false;
    };
    let proof = draft.proof();
    let now = services.clock.now();
    let result = local
        .read_session(&owner.id, move |store, id| {
            let snapshot = store.client.snapshot()?;
            let Some(consent) = snapshot.get::<ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))?
            else {
                return Ok(None);
            };
            if consent.enabled != 1
                || consent.notice_version != ycoding_schema::telemetry::CURRENT_NOTICE_VERSION
                || consent.decided_at < 0
                || consent.decided_at >= draft.start
                || draft.start > now
            {
                return Ok(None);
            }
            let Some(admission) =
                snapshot.get::<AdmissionReceiptTable>(&key(draft.input.as_lossless()))?
            else {
                return Ok(None);
            };
            if &admission.session_id != id.as_lossless()
                || admission.time_created <= consent.decided_at
                || admission.time_created > now
                || admission.caused_by.is_some()
                || admission.coordination_group_id.is_some()
                || admission.input_origin.as_ref().and_then(|s| s.as_str()) != Some("direct")
            {
                return Ok(None);
            }
            let Some(window) = Window::read(&snapshot) else {
                return Ok(None);
            };
            let owner = owner_key(id.as_lossless());
            let reference = window.0.iter().rev().find(|prior| {
                prior.supports_receipt_first()
                    && prior.repository == repository
                    && prior.family == family
                    && prior.owner != owner
                    && prior.proof != proof
                    && prior.time < admission.time_created
                    && prior.time >= consent.decided_at.max(now.saturating_sub(TTL))
            });
            Ok(reference.map(|prior| Plan {
                input: draft.input,
                family,
                proof,
                reference: prior.event.clone(),
            }))
        })
        .await;
    let Ok(Some(plan)) = result else { return false };
    if !access.current().await {
        return false;
    }
    let mut run = run.lock().await;
    if !matches!(
        run.phase,
        super::HarnessRunPhase::Before(_) | super::HarnessRunPhase::Open
    ) {
        return false;
    }
    if let Some(prior) = &run.plan {
        return prior.input == plan.input
            && prior.family == plan.family
            && prior.proof == plan.proof
            && prior.reference == plan.reference;
    }
    run.plan = Some(plan);
    true
}

pub(in crate::session) struct Prepared {
    input: msg::Id,
    final_message: msg::Id,
    agent: LosslessString,
    project: LosslessString,
    started: i64,
    at: Instant,
    record: Record,
}

#[derive(Default)]
pub(in crate::session) struct Pending(Mutex<BTreeMap<session::Id, Prepared>>);

impl Pending {
    pub(super) fn stage(&self, id: session::Id, work: Prepared) {
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|_, value| value.at.elapsed() < PUBLISH_WITHIN);
        if pending.len() < CAP {
            pending.insert(id, work);
        } else {
            tracing::warn!(reason = "capacity", "Verified work observation missed");
        }
    }
    pub(in crate::session) fn take(&self, id: &session::Id) -> Option<Prepared> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
            .filter(|value| value.at.elapsed() < PUBLISH_WITHIN)
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Window(Vec<Record>);

impl Window {
    fn decode(value: &JsonValue) -> Option<Self> {
        if !matches!(value,JsonValue::Array(items) if items.len()<=CAP) {
            return None;
        }
        let mut window: Self = serde_json::from_str(&stringify_json(value)).ok()?;
        window.validate_strategies();
        Some(window)
    }
    fn load(tx: &mut Write<'_>) -> Result<Option<Self>, Error> {
        match tx.get::<KvTable>(&key(&VERIFIED_WINDOW.into())) {
            Ok(Some(row)) => Ok(Self::decode(row.value.value())),
            Ok(None) | Err(Error::UnregisteredTable(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
    fn validate_strategies(&mut self) {
        for index in 0..self.0.len() {
            let (prior, rest) = self.0.split_at_mut(index);
            let row = &mut rest[0];
            let Some(strategy) = &mut row.strategy else {
                continue;
            };
            if !prior.iter().any(|p| {
                p.event == strategy.reference
                    && p.supports_receipt_first()
                    && p.family == row.family
                    && p.repository == row.repository
                    && p.proof != row.proof
                    && p.owner != row.owner
            }) {
                row.strategy = None;
            } else if strategy.followed != row.history.and_then(|h| h.reused_fact) {
                strategy.followed = None;
            }
        }
    }
    fn save(&mut self, tx: &mut Write<'_>, now: i64) -> Result<(), Error> {
        self.validate_strategies();
        let key = &VERIFIED_WINDOW.into();
        if self.0.is_empty() {
            resources::remove_kv(tx, key)?;
            return Ok(());
        }
        let encoded =
            serde_json::to_string(self).map_err(|_| Error::Rejected("Invalid verified work"))?;
        let value = parse_json(&encoded).map_err(|_| Error::Rejected("Invalid verified work"))?;
        resources::set_kv(tx, key, &Document::new(value)?, now)
    }
    pub(crate) fn read(snapshot: &Snapshot) -> Option<Self> {
        let doc = resources::get_kv(snapshot, &VERIFIED_WINDOW.into()).ok()??;
        Self::decode(doc.value())
    }
    pub(crate) fn summary(
        &self,
        repositories: &BTreeSet<&str>,
        since: i64,
        now: i64,
    ) -> Option<Summary> {
        let owners = repositories
            .iter()
            .map(|id| sha256(id))
            .collect::<BTreeSet<_>>();
        let mut result = Summary::default();
        let mut matched = BTreeMap::new();
        let mut supporting = BTreeSet::new();
        for row in self.0.iter().filter(|v| {
            v.time >= since.max(now.saturating_sub(TTL))
                && v.time <= now
                && owners.contains(&v.repository)
        }) {
            result.tasks += 1;
            if let Some(strategy) = &row.strategy
                && supporting.contains(&strategy.reference)
            {
                result.planned += 1;
                result.followed += u64::from(strategy.followed == Some(true));
                result.unobserved += u64::from(strategy.followed.is_none());
            }
            if row.supports_receipt_first() {
                supporting.insert(&row.event);
            }
            if !row.verified {
                continue;
            }
            result.verified += 1;
            result.tests += u64::from(row.tests);
            result.actions += u64::from(row.actions);
            if let Some(p) = row.history {
                result.known += 1;
                result.searches += u64::from(p.attempts);
                result.scans += u64::from(p.scans);
                result.reused += u64::from(p.reuses);
                result.ranges += u64::from(p.ranges);
                result.bytes += p.bytes;
            }
            let prior = matched.entry(&row.family).or_insert(row);
            if prior.owner != row.owner && prior.proof != row.proof {
                result.comparable += 1;
            }
            if row.lookups > 1 || row.history.is_some_and(|p| p.scans > 1) {
                result.opportunities += 1;
            }
        }
        (result.tasks > 0).then_some(result)
    }
}

#[derive(Default)]
pub(crate) struct Summary {
    pub tasks: u64,
    pub verified: u64,
    pub tests: u64,
    pub actions: u64,
    pub known: u64,
    pub searches: u64,
    pub scans: u64,
    pub reused: u64,
    pub ranges: u64,
    pub bytes: u64,
    pub comparable: u64,
    pub opportunities: u64,
    pub planned: u64,
    pub followed: u64,
    pub unobserved: u64,
}

impl Prepared {
    pub(in crate::session) fn publish(
        mut self,
        tx: &mut Write<'_>,
        receipt: &Receipt,
    ) -> Result<(), Error> {
        let id = receipt.session_id.as_lossless();
        if self.input != receipt.input_id
            || self.final_message != receipt.assistant_message_id
            || self.record.owner != owner_key(id)
            || self.at.elapsed() >= PUBLISH_WITHIN
        {
            return Ok(());
        }
        let Some(consent) = tx.get::<ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))? else {
            return Ok(());
        };
        if consent.enabled != 1
            || consent.notice_version != ycoding_schema::telemetry::CURRENT_NOTICE_VERSION
            || consent.decided_at < 0
            || consent.decided_at >= self.started
            || self.started > receipt.created
        {
            return Ok(());
        }
        let Some(owner) = tx.get::<SessionTable>(&key(id))? else {
            return Ok(());
        };
        if owner.time_removed.is_some()
            || owner.time_archived.is_some()
            || owner.revert.is_some()
            || owner.project_id != self.project
            || owner.agent.as_ref().is_some_and(|a| a != &self.agent)
            || owner.scope.as_str() != Some("bound")
            || owner.parent_id.is_some()
            || owner.fork_session_id.is_some()
            || owner.origin.is_some()
        {
            return Ok(());
        }
        let Some(admission) = tx.get::<AdmissionReceiptTable>(&key(self.input.as_lossless()))?
        else {
            return Ok(());
        };
        if &admission.session_id != id
            || admission.time_created <= consent.decided_at
            || admission.caused_by.is_some()
            || admission.input_origin.as_ref().and_then(|v| v.as_str()) != Some("direct")
            || admission.coordination_group_id.is_some()
        {
            return Ok(());
        }
        let Some(message) = tx.get::<MessageTable>(&key(self.final_message.as_lossless()))? else {
            return Ok(());
        };
        if &message.session_id != id
            || !matches!(message.info()?, msg::Info::Assistant(reply)
                if reply.rating != Some(msg::Rating::Down) && reply.error.is_none()
                && reply.time.completed.is_some() && reply.agent == self.agent)
        {
            return Ok(());
        }
        let mut window = Window::load(tx)?.unwrap_or_default();
        let now = receipt.created;
        self.record.event = sha256(&stringify_json(&receipt.id.encode()));
        self.record.time = now;
        self.record.duration = now - self.started;
        window.0.retain(|value| {
            value.time >= consent.decided_at.max(now.saturating_sub(TTL))
                && value.owner != self.record.owner
        });
        if window.0.len() >= CAP {
            window.0.remove(0);
        }
        window.0.push(self.record);
        window.save(tx, now)
    }
}

pub(crate) fn expire(tx: &mut Write<'_>, cutoff: i64) -> Result<(), Error> {
    let Some(mut window) = Window::load(tx)? else {
        return Ok(());
    };
    let prior = window.0.len();
    window.0.retain(|value| value.time >= cutoff);
    if window.0.len() != prior {
        window.save(tx, cutoff)?;
    }
    Ok(())
}

pub(in crate::session) fn revoke(
    tx: &mut Write<'_>,
    owner: &LosslessString,
    now: i64,
) -> Result<(), Error> {
    let Some(mut window) = Window::load(tx)? else {
        return Ok(());
    };
    let digest = owner_key(owner);
    let prior = window.0.len();
    window.0.retain(|value| value.owner != digest);
    if window.0.len() != prior {
        window.save(tx, now)?;
        ycoding_store::analytics::privacy_changed(tx, Vec::new(), false)?;
    }
    Ok(())
}

#[cfg(test)]
mod integration;
#[cfg(test)]
mod tests;
