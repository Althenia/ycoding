use super::{Limits, Stop, Summary, Task, Ticket, budget, digest, now, task};
use crate::{
    exec::CancellationToken,
    platform::git,
    resources::memory::{format, okf},
    tools::code_mode::Cancellation,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::{Duration, Instant},
};

const MAX_SOURCES: usize = 32;
const MAX_INPUT: usize = 128 * 1024;
const MAX_CYCLES: usize = 16;
const CHECKS: &str = "git-source-set/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    CallsV1,
    LocalityV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    IndividualV1,
    BatchV1,
    DirectoryV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    ResolveSources,
    VerifyCitations,
    Stop,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Measurement {
    pub strategy: Strategy,
    pub calls: usize,
    pub bytes: usize,
    pub micros: u64,
    pub facts: usize,
    pub missed: usize,
    pub stale: usize,
    pub claims: usize,
    pub verified: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Run {
    pub policy: Policy,
    pub proposal: Strategy,
    pub probe: Measurement,
    pub composed: Measurement,
    pub transfer: Measurement,
    pub evaluation: Measurement,
    pub discovery_micros: u64,
    pub later_net_micros: i64,
    pub later_net_calls: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Cycle {
    pub revision: String,
    pub parent: Option<String>,
    pub started_ms: i64,
    pub expires_ms: i64,
    pub snapshot: String,
    pub study: String,
    pub transfer: String,
    pub evaluation: String,
    pub choice: Choice,
    pub baseline: Measurement,
    pub transfer_control: Measurement,
    pub evaluation_control: Measurement,
    pub incumbent: Run,
    pub challenger: Option<Run>,
    pub retained_policy: Policy,
    pub next: Choice,
    pub elapsed_micros: u64,
    pub verifier_micros: u64,
    pub provider_calls: u32,
    pub added_tokens: u32,
    pub provider_spend_microusd: u64,
    pub reason: String,
    pub criteria: String,
    pub limit: u32,
    pub probes: u32,
    pub attempt: String,
    groups: Vec<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Learning {
    pub current: Option<String>,
    pub cycles: Vec<Cycle>,
    pub improvement_established: bool,
    reversals: Vec<Reversal>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Reversal {
    from: String,
    to: String,
    at_ms: i64,
}

impl Learning {
    pub fn json(&self) -> String {
        serde_json::to_string(self).expect("bounded discovery ledger")
    }
    pub fn active(&self) -> Option<&Cycle> {
        let revision = self.current.as_ref()?;
        self.cycles
            .iter()
            .find(|c| &c.revision == revision && c.expires_ms > now())
    }
    pub(super) fn retain(&mut self, rows: &[Summary], repo: &str) {
        self.cycles.retain(|cycle| {
            rows.iter().any(|r| {
                r.repository == repo
                    && r.id == cycle.attempt
                    && r.finished_ms.is_some()
                    && r.stop.is_none()
                    && r.discovery.is_some()
            })
        });
        self.reversals
            .retain(|r| self.cycles.iter().any(|c| c.revision == r.from));
        if self.active().is_none() {
            self.current = None;
        }
    }
    pub(super) fn record(&mut self, cycle: Cycle) -> Result<(), Stop> {
        if self.current != cycle.parent {
            return Err(Stop::Stale);
        }
        if self.cycles.len() >= MAX_CYCLES {
            return Err(Stop::Busy);
        }
        if self
            .cycles
            .iter()
            .any(|other| other.groups.iter().any(|key| cycle.groups.contains(key)))
        {
            return Err(Stop::RepeatedOwner);
        }
        self.current = Some(cycle.revision.clone());
        self.cycles.push(cycle);
        Ok(())
    }
    pub(super) fn revert(&mut self, expected: &str, previous: &str) -> Result<(), Stop> {
        let tip = self.active().ok_or(Stop::Stale)?;
        if tip.revision != expected
            || tip.parent.as_deref() != Some(previous)
            || !self.cycles.iter().any(|c| {
                c.revision == previous && c.expires_ms > now() && c.snapshot == tip.snapshot
            })
        {
            return Err(Stop::Stale);
        }
        self.reversals.push(Reversal {
            from: expected.into(),
            to: previous.into(),
            at_ms: now(),
        });
        self.current = Some(previous.into());
        Ok(())
    }
}

struct Case {
    id: String,
    paths: Vec<String>,
    citations: BTreeMap<String, String>,
    body: String,
}

fn allowed(path: &str) -> bool {
    path.len() <= 320
        && path.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && (!part.starts_with('.') || part == ".oxlintrc.json")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

impl Case {
    fn prepare(task: &Task, git: &git::Service, input: &str) -> Result<Self, Stop> {
        let raw = task::blob(git, &task.root, task.revision(), input, MAX_INPUT)?;
        let okf::Parsed::Concept(doc) = okf::parse(&raw) else {
            return Err(Stop::UnsupportedTask);
        };
        if !doc.meta.status.current()
            || doc.meta.stale(chrono::Utc::now())
            || doc.meta.superseded_by.is_some()
            || doc.meta.sources.len() > MAX_SOURCES
        {
            return Err(Stop::UnsafeInput);
        }
        let mut paths = BTreeSet::new();
        let mut citations = BTreeMap::new();
        for source in doc.meta.sources {
            let Some(target) = source.resource.strip_prefix("repo:///") else {
                continue;
            };
            let path = target.split('#').next().ok_or(Stop::UnsafeInput)?;
            if !allowed(path) || path == input {
                return Err(Stop::UnsafeInput);
            }
            paths.insert(path.to_owned());
            if citations
                .insert(source.id.ok_or(Stop::UnsafeInput)?, source.resource)
                .is_some()
            {
                return Err(Stop::UnsafeInput);
            }
        }
        if paths.len() < 2 {
            return Err(Stop::InsufficientSignals);
        }
        Ok(Self {
            id: digest(&format!("{}:{input}:{}", task.repository(), digest(&raw))),
            paths: paths.into_iter().collect(),
            citations,
            body: doc.body,
        })
    }
    fn claims(&self) -> Result<usize, Stop> {
        let mut cited = BTreeSet::new();
        let mut bound = BTreeMap::new();
        for (_, line) in okf::prose_lines(&self.body) {
            if let Some((label, resource)) = line
                .strip_prefix("[^")
                .and_then(|text| text.split_once("]:"))
            {
                if bound
                    .insert(label.to_owned(), resource.trim().to_owned())
                    .is_some()
                {
                    return Err(Stop::UnsupportedTask);
                }
            } else {
                cited.extend(okf::footnote_labels(&line));
            }
        }
        if self
            .citations
            .iter()
            .any(|(id, value)| !cited.contains(id) || bound.get(id) != Some(value))
        {
            return Err(Stop::UnsupportedTask);
        }
        Ok(self.citations.len())
    }
}

struct Experiment<'a> {
    task: &'a Task,
    ticket: &'a Ticket,
    git: git::Service,
    attempts: &'a mut u32,
    limits: Limits,
    choice: Choice,
    verification: Duration,
}

type Entries = BTreeMap<String, (String, u64)>;

impl Experiment<'_> {
    fn check_head(&self) -> Result<(), Stop> {
        self.ticket.checkpoint()?;
        let found = self
            .git
            .discover(&self.task.root)
            .map_err(|_| Stop::NotRepository)?
            .ok_or(Stop::NotRepository)?;
        if found.worktree != self.task.root
            || self.git.head(&found).map_err(|_| Stop::Stale)?.as_deref()
                != Some(self.task.revision())
        {
            return Err(Stop::Stale);
        }
        Ok(())
    }
    fn verify(&mut self, case: &Case) -> Result<Entries, Stop> {
        self.ticket.checkpoint()?;
        let start = Instant::now();
        let requests = case
            .paths
            .iter()
            .map(|p| format!("{}:{p}\n", self.task.revision()))
            .collect::<String>();
        let out = self
            .git
            .checked(
                "discovery",
                &self.task.root,
                &["cat-file", "--batch-check"],
                Some(requests.as_bytes()),
                None,
            )
            .map_err(|_| Stop::UnsupportedTask)?;
        let text = std::str::from_utf8(&out.stdout).map_err(|_| Stop::UnsafeInput)?;
        let mut verified = Entries::new();
        if text.lines().count() != case.paths.len() {
            return Err(Stop::UnsafeInput);
        }
        for (path, line) in case.paths.iter().zip(text.lines()) {
            let mut parts = line.split_ascii_whitespace();
            let (Some(object), Some("blob"), Some(size), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(Stop::UnsupportedTask);
            };
            verified.insert(
                path.clone(),
                (object.into(), size.parse().map_err(|_| Stop::UnsafeInput)?),
            );
        }
        self.verification += start.elapsed();
        Ok(verified)
    }
    fn measure(
        &mut self,
        case: &Case,
        expected: &Entries,
        strategy: Strategy,
    ) -> Result<Measurement, Stop> {
        self.ticket.checkpoint()?;
        if *self.attempts >= self.limits.max_attempts {
            return Err(Stop::AttemptLimit);
        }
        *self.attempts += 1;
        let start = Instant::now();
        let mut entries = Entries::new();
        let (mut calls, mut bytes) = (0, 0);
        let mut groups = BTreeMap::<&str, Vec<&str>>::new();
        for path in &case.paths {
            let group = match strategy {
                Strategy::IndividualV1 => path.as_str(),
                Strategy::BatchV1 => "",
                Strategy::DirectoryV1 => path.rsplit_once('/').map_or("", |(parent, _)| parent),
            };
            groups.entry(group).or_default().push(path);
        }
        for group in groups.values() {
            self.ticket.checkpoint()?;
            let mut args = vec![
                "--literal-pathspecs",
                "ls-tree",
                "-lz",
                self.task.revision(),
                "--",
            ];
            args.extend_from_slice(group);
            let output = self
                .git
                .checked("discovery", &self.task.root, &args, None, None)
                .map_err(|_| Stop::UnsupportedTask)?;
            calls += 1;
            bytes += output.stdout.len();
            let records = std::str::from_utf8(&output.stdout).map_err(|_| Stop::UnsafeInput)?;
            for record in records.split_terminator('\0') {
                let (meta, name) = record.split_once('\t').ok_or(Stop::UnsafeInput)?;
                let mut terms = meta.split_ascii_whitespace();
                let (Some("100644" | "100755"), Some("blob"), Some(object), Some(size), None) = (
                    terms.next(),
                    terms.next(),
                    terms.next(),
                    terms.next(),
                    terms.next(),
                ) else {
                    return Err(Stop::UnsafeInput);
                };
                if !group.contains(&name)
                    || entries
                        .insert(
                            name.into(),
                            (object.into(), size.parse().map_err(|_| Stop::UnsafeInput)?),
                        )
                        .is_some()
                {
                    return Err(Stop::UnsafeInput);
                }
            }
        }
        let claims = if self.choice == Choice::VerifyCitations {
            case.claims()?
        } else {
            0
        };
        let micros = start.elapsed().as_micros() as u64;
        let missed = expected
            .keys()
            .filter(|p| !entries.contains_key(*p))
            .count();
        let stale = entries
            .iter()
            .filter(|(path, value)| expected.get(*path) != Some(*value))
            .count();
        Ok(Measurement {
            strategy,
            calls,
            bytes,
            micros,
            facts: entries.len(),
            missed,
            stale,
            claims,
            verified: entries == *expected,
        })
    }

    fn propose(
        &mut self,
        policy: Policy,
        study: &Case,
        expected: &Entries,
        baseline: &Measurement,
    ) -> Result<(Measurement, Measurement), Stop> {
        if !baseline.verified || baseline.calls < 2 {
            return Err(Stop::InsufficientSignals);
        }
        let strategy = match policy {
            Policy::CallsV1 => Strategy::BatchV1,
            Policy::LocalityV1 => Strategy::DirectoryV1,
        };
        let probe = self.measure(study, expected, strategy)?;
        let chosen =
            if probe.verified && probe.calls < baseline.calls && probe.bytes <= baseline.bytes {
                strategy
            } else {
                baseline.strategy
            };
        let composed = self.measure(study, expected, chosen)?;
        Ok((probe, composed))
    }
}

fn deploy(candidate: &(Measurement, Measurement)) -> Strategy {
    if candidate.1.verified {
        candidate.1.strategy
    } else {
        Strategy::IndividualV1
    }
}

impl Run {
    fn finish(
        policy: Policy,
        (probe, composed): (Measurement, Measurement),
        transfer: Measurement,
        evaluation: Measurement,
        control: &Measurement,
        later: &Measurement,
    ) -> Self {
        let discovery_micros = probe.micros + composed.micros;
        let later_net_micros = (control.micros + later.micros) as i64
            - (discovery_micros + transfer.micros + evaluation.micros) as i64;
        let later_net_calls = (control.calls + later.calls) as i64
            - (probe.calls + composed.calls + transfer.calls + evaluation.calls) as i64;
        Self {
            policy,
            proposal: probe.strategy,
            probe,
            composed,
            transfer,
            evaluation,
            discovery_micros,
            later_net_micros,
            later_net_calls,
        }
    }
}

fn execute(
    task: &Task,
    ticket: &Ticket,
    inputs: [&str; 3],
    limits: Limits,
    prior: &Learning,
    started_ms: i64,
    attempts: &mut u32,
) -> Result<Cycle, Stop> {
    let snapshot = digest(task.revision());
    let previous = prior
        .active()
        .filter(|c| c.snapshot == snapshot && limits.recall_limit > 0);
    let choice = previous.map_or(Choice::ResolveSources, |c| c.next);
    let mut work = Experiment {
        task,
        ticket,
        git: git::Service::new(MAX_INPUT)
            .for_housekeeping(ticket.deadline, CancellationToken::new()),
        limits,
        attempts,
        choice,
        verification: Duration::ZERO,
    };
    work.check_head()?;
    let [a, b, c] = inputs.map(|p| Case::prepare(task, &work.git, p));
    let (a, b, c) = (a?, b?, c?);
    let mut groups = BTreeSet::new();
    for case in [&a, &b, &c] {
        for name in &case.paths {
            let key = digest(&format!("{}:{name}", task.repository()));
            if !groups.insert(key.clone()) || prior.cycles.iter().any(|r| r.groups.contains(&key)) {
                return Err(Stop::RepeatedOwner);
            }
        }
    }
    if choice == Choice::Stop || a.paths.len() < limits.min_signals as usize {
        return Err(Stop::InsufficientSignals);
    }
    let policy = previous.map_or(Policy::CallsV1, |p| p.retained_policy);
    let key = work.verify(&a)?;
    let baseline = work.measure(&a, &key, Strategy::IndividualV1)?;
    let challenger = previous
        .map(|_| work.propose(Policy::LocalityV1, &a, &key, &baseline))
        .transpose()?;
    let incumbent = work.propose(policy, &a, &key, &baseline)?;
    let transfer_key = work.verify(&b)?;
    let transfer_control = work.measure(&b, &transfer_key, Strategy::IndividualV1)?;
    let transfer = work.measure(&b, &transfer_key, deploy(&incumbent))?;
    let rival_transfer = challenger
        .as_ref()
        .map(|r| work.measure(&b, &transfer_key, deploy(r)))
        .transpose()?;
    let evaluation_key = work.verify(&c)?;
    let eval_strategy = |pair, passed| {
        if passed {
            deploy(pair)
        } else {
            Strategy::IndividualV1
        }
    };
    let rival_eval = challenger
        .as_ref()
        .zip(rival_transfer.as_ref())
        .map(|(r, t)| work.measure(&c, &evaluation_key, eval_strategy(r, t.verified)))
        .transpose()?;
    let evaluation = work.measure(
        &c,
        &evaluation_key,
        eval_strategy(&incumbent, transfer.verified),
    )?;
    let evaluation_control = work.measure(&c, &evaluation_key, Strategy::IndividualV1)?;
    work.check_head()?;
    if !transfer_control.verified || !evaluation_control.verified {
        return Err(Stop::InvalidPrior);
    }
    let challenger = challenger
        .zip(rival_transfer)
        .zip(rival_eval)
        .map(|((pair, t), e)| {
            Run::finish(
                Policy::LocalityV1,
                pair,
                t,
                e,
                &transfer_control,
                &evaluation_control,
            )
        });
    let incumbent = Run::finish(
        policy,
        incumbent,
        transfer,
        evaluation,
        &transfer_control,
        &evaluation_control,
    );
    let transferred = incumbent.transfer.verified
        && incumbent.evaluation.verified
        && incumbent.transfer.calls < transfer_control.calls
        && incumbent.evaluation.calls < evaluation_control.calls;
    let next = if transferred && choice == Choice::ResolveSources {
        Choice::VerifyCitations
    } else {
        Choice::Stop
    };
    let revision = digest(&format!(
        "{CHECKS}:{}:{}:{}:{}:{}",
        task.repository(),
        snapshot,
        a.id,
        b.id,
        c.id
    ));
    Ok(Cycle {
        revision,
        parent: prior.current.clone(),
        started_ms,
        expires_ms: started_ms + 7 * budget::DAY,
        snapshot,
        study: a.id,
        transfer: b.id,
        evaluation: c.id,
        choice,
        baseline,
        transfer_control,
        evaluation_control,
        incumbent,
        challenger,
        retained_policy: policy,
        next,
        elapsed_micros: ticket.start.elapsed().as_micros() as u64,
        verifier_micros: work.verification.as_micros() as u64,
        provider_calls: 0,
        added_tokens: 0,
        provider_spend_microusd: 0,
        reason: if transferred {
            "transfer_observed_insufficient_independent_pairs"
        } else {
            "no_verified_transfer"
        }
        .into(),
        criteria: CHECKS.into(),
        limit: limits.max_attempts,
        probes: *work.attempts,
        attempt: ticket.id().to_owned(),
        groups: groups.into_iter().collect(),
    })
}

pub fn discover(
    task: &Task,
    data: &Path,
    inputs: [&str; 3],
    limits: Limits,
    cancel: &Cancellation,
) -> Result<Learning, Stop> {
    let limits = task.limits(limits)?;
    if inputs.iter().collect::<BTreeSet<_>>().len() != 3
        || inputs.iter().any(|path| {
            !allowed(path)
                || path
                    .strip_prefix("docs/okf/")
                    .and_then(|p| p.strip_suffix(".md"))
                    .is_none_or(|id| format::require_id(id).is_err())
        })
    {
        return Err(Stop::UnsafeInput);
    }
    if cancel.is_cancelled() {
        return Err(Stop::Cancelled);
    }
    let prior = budget::learning(data, task.repository())?;
    if prior.cycles.len() >= MAX_CYCLES {
        return Err(Stop::Busy);
    }
    let needed = if prior.active().is_some() { 11 } else { 7 };
    if limits.max_attempts < needed {
        return Err(Stop::AttemptLimit);
    }
    let job = digest(&format!(
        "{CHECKS}:{}:{}",
        task.revision(),
        inputs.join("\0")
    ));
    let (ticket, row) = task.reserve_inner(data, limits, cancel, None, None, Some(job))?;
    let mut attempts = 0;
    let result = execute(
        task,
        &ticket,
        inputs,
        limits,
        &prior,
        row.started_ms,
        &mut attempts,
    );
    ticket.finish_discovery(result, attempts)
}
