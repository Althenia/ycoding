use super::{
    Basis, Budget, Candidate, Ceiling, Completion, Component, Composition, Controller, Detail,
    Edit, Error, EvaluationBasis, Event, Events, Execution, Experience, Experiences,
    FixtureOutcome, Mode, Observation, Outcome, Pending, Prepared, PriorEvidence, Prober, Proposer,
    Reflection, Replay, Settings, Stage, Strategy, Task, Version, VersionId, Versions,
    comparison::{self, Batch, Receipt},
    rules,
    service::effective,
};
use crate::resources::memory::format::sha256;
use std::{
    collections::{BTreeSet, HashMap},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::Poll,
};
use ycoding_schema::session;

const ASSUMED_CONFIDENCE: f32 = 0.5;
const ID_CHARS: usize = 60;

pub struct Parts {
    pub proposer: Arc<dyn Proposer>,
    pub prober: Arc<dyn Prober>,
    pub versions: Arc<dyn Versions>,
    pub experiences: Arc<dyn Experiences>,
    pub events: Arc<dyn Events>,
}

pub struct Engine {
    settings: Settings,
    parts: Parts,
    clock: Box<dyn Fn() -> i64 + Send + Sync>,
    compositions: Mutex<HashMap<session::Id, Composition>>,
    verify_composition: bool,
    operator_state: Option<std::path::PathBuf>,
    comparisons: Option<std::path::PathBuf>,
    #[cfg(target_os = "linux")]
    canonical: Option<(crate::resources::config::Roots, String)>,
}

#[derive(Clone, Copy, Default)]
struct Spent {
    tokens: u64,
    latency_ms: u64,
}

#[derive(Default)]
struct Probes {
    eligible: Vec<Candidate>,
    executions: Vec<Execution>,
    receipts: Vec<Receipt>,
}

struct Pairing<'a> {
    base: &'a Version,
    baseline: Option<&'a Execution>,
    finding: &'static str,
}

struct Run {
    task: Task,
    comparison: Option<(String, [u8; 32])>,
    round: u8,
    ceiling: Ceiling,
    lessons: Vec<Experience>,
    budget: Budget,
    spent: Spent,
    baseline: Option<Execution>,
    probes: Vec<Execution>,
    composition: Option<Composition>,
}

impl Run {
    fn candidate_id(&self, candidate: &Candidate) -> String {
        comparison::candidate_id(
            self.comparison
                .as_ref()
                .map_or("", |(task, _)| task.as_str()),
            self.round,
            &candidate.base,
            &rules::identify(Some(&candidate.base), &candidate.harness),
        )
    }

    fn prior(&self) -> PriorEvidence<'_> {
        PriorEvidence {
            probes: &self.probes,
            composition: self.composition.as_ref(),
            lessons: &self.lessons,
        }
    }

    fn left(&self) -> Budget {
        Budget {
            tokens: self.budget.tokens.saturating_sub(self.spent.tokens),
            latency_ms: self.budget.latency_ms.saturating_sub(self.spent.latency_ms),
            ..self.budget
        }
    }
}

enum Round {
    Kept(Vec<Edit>),
    Stopped(Stage, &'static str),
}

impl Engine {
    pub fn new(settings: Settings, parts: Parts) -> Self {
        Self::with_clock(
            settings,
            parts,
            Box::new(|| chrono::Utc::now().timestamp_millis()),
        )
    }

    pub fn with_clock(
        settings: Settings,
        parts: Parts,
        clock: Box<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            settings,
            parts,
            clock,
            compositions: Mutex::new(HashMap::new()),
            verify_composition: false,
            operator_state: None,
            comparisons: None,
            #[cfg(target_os = "linux")]
            canonical: None,
        }
    }

    pub fn with_composition_verification(mut self) -> Self {
        self.verify_composition = true;
        self
    }

    pub fn with_operator_approvals(mut self, state: std::path::PathBuf) -> Self {
        self.operator_state = Some(state);
        self
    }

    pub fn with_comparison_directory(mut self, directory: std::path::PathBuf) -> Self {
        self.comparisons = Some(directory);
        self
    }

    async fn record_comparison(
        &self,
        run: &Run,
        pairing: &Pairing<'_>,
        phase: &'static str,
        probes: Vec<Receipt>,
        parents: Vec<String>,
        result: &'static str,
    ) {
        let (Some(directory), Some((task, salt))) = (&self.comparisons, &run.comparison) else {
            return;
        };
        let directory = directory.clone();
        let batch = Batch {
            task: task.clone(),
            round: run.round,
            phase,
            base: pairing.base.id.clone(),
            baseline: pairing
                .baseline
                .filter(|baseline| baseline.tokens.is_some())
                .cloned(),
            basis: self.parts.prober.basis(),
            finding: pairing.finding,
            evidence: if pairing.finding == "settled-observation" {
                run.lessons
                    .iter()
                    .filter(|lesson| {
                        lesson.basis == Basis::Observed && lesson.strategy == Strategy::Failure
                    })
                    .flat_map(|lesson| lesson.evidence.iter())
                    .filter(|reference| is_settled_reference(reference))
                    .take(64)
                    .map(|reference| sha256([salt.as_slice(), reference.as_bytes()].concat()))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            },
            probes,
            parents,
            result,
        };
        let write = crate::exec::spawn_blocking(move || comparison::write(&directory, batch)).await;
        if !matches!(write, Ok(Ok(()))) {
            tracing::warn!("Harness comparison record could not be written");
        }
    }

    #[cfg(target_os = "linux")]
    pub fn with_canonical_agents(
        mut self,
        roots: crate::resources::config::Roots,
        repository: String,
    ) -> Self {
        self.canonical = Some((roots, repository));
        self
    }

    fn emit(&self, session: &session::Id, stage: Stage, detail: Detail) {
        self.parts.events.emit(Event {
            session: session.clone(),
            stage,
            mode: self.settings.mode,
            detail,
        });
    }

    fn skipped(
        &self,
        run: Option<Run>,
        task: &Task,
        stage: Stage,
        reason: impl Into<String>,
        version: Version,
        lessons: &[Experience],
    ) -> Prepared {
        self.emit(&task.session, stage, Detail::Skipped(reason.into()));
        Prepared {
            version,
            adopted: Vec::new(),
            baseline: run.as_ref().and_then(|run| run.baseline.clone()),
            probes: run
                .as_ref()
                .map(|run| run.probes.clone())
                .unwrap_or_default(),
            lessons: lessons.to_vec(),
        }
    }

    async fn run(&self, task: Task, ceiling: Ceiling) -> Result<Prepared, Error> {
        let head = self.parts.versions.current().await?;
        if self.settings.mode == Mode::Disabled {
            return Ok(self.skipped(None, &task, Stage::Baseline, "disabled", head, &[]));
        }
        if let Some(state) = &self.operator_state {
            let state = state.clone();
            crate::exec::spawn_blocking(move || super::approvals::Approvals::read(&state))
                .await
                .map_err(|error| Error::Unavailable(error.to_string()))??;
        }
        // Carry forward additive safety guidance without inheriting prior task edits.
        let mut origin = rules::genesis();
        if let Some(guardrails) = head.harness.items.get(&Component::Guardrails) {
            if head.harness.items.len() == 1 {
                origin = head.clone();
            } else {
                origin
                    .harness
                    .items
                    .insert(Component::Guardrails, guardrails.clone());
                origin.id = rules::identify(None, &origin.harness);
            }
        }
        let budget = effective(&self.settings);
        if exhausted(&budget) {
            return Err(Error::Budget("no tokens or latency are allowed".into()));
        }
        let lessons = self
            .parts
            .experiences
            .recall(&task, self.settings.recall_limit)
            .await
            .unwrap_or_default();
        let mut run = Run {
            task,
            comparison: self.comparisons.as_ref().and_then(|_| {
                let task = crate::platform::identifier("harness-task-").ok()?;
                Some((task, crate::platform::random().ok()?))
            }),
            round: 0,
            ceiling,
            lessons,
            budget,
            spent: Spent::default(),
            baseline: None,
            probes: Vec::new(),
            composition: None,
        };
        let rounds = if self.settings.mode == Mode::Sequential {
            budget.depth.max(1)
        } else {
            1
        };
        #[cfg(target_os = "linux")]
        let canonical = match &self.canonical {
            Some((roots, repository)) => {
                let roots_owned = roots.clone();
                let max_item_bytes = run.ceiling.max_item_bytes;
                let content = crate::exec::spawn_blocking(move || {
                    let bytes = super::resources::snapshot_global_agents(&roots_owned).ok()?;
                    let content = String::from_utf8(bytes).ok()?;
                    if content.len() > max_item_bytes
                        || content.len()
                            > crate::resources::instruction_discovery::DEFAULT_MAX_BYTES
                    {
                        return None;
                    }
                    Some(content)
                })
                .await
                .ok()
                .flatten();
                content.map(|content| (roots, repository, content))
            }
            None => None,
        };
        let mut working = origin.clone();
        #[cfg(target_os = "linux")]
        if let Some((_, _, content)) = &canonical {
            working
                .harness
                .items
                .entry(Component::SystemPrompt)
                .or_default()
                .push(super::Item {
                    key: super::CANONICAL_AGENTS.into(),
                    content: content.clone(),
                });
            working.id = rules::identify(working.parent.as_ref(), &working.harness);
        }
        let mut adopted: Vec<Edit> = Vec::new();
        let mut stopped = (Stage::Compose, "no-improvement");
        for round in 1..=rounds {
            run.round = round;
            let evaluated = self.round(&mut run, &working).await;
            use ycoding_store::analytics::operations::{
                Metric, Outcome as MetricOutcome, record_workload,
            };
            let outcome = match &evaluated {
                Err(_)
                | Ok(Round::Stopped(_, "baseline-unavailable" | "verification-unavailable")) => {
                    MetricOutcome::Failed
                }
                Ok(Round::Stopped(_, "budget-exhausted")) => MetricOutcome::Cancelled,
                Ok(_) => MetricOutcome::Ok,
            };
            let workload = match self.parts.prober.basis() {
                EvaluationBasis::DryRun => 1,
                EvaluationBasis::Fixture => 2,
            };
            record_workload(Metric::HarnessEvaluation, 1, outcome, workload, 0);
            match evaluated? {
                Round::Stopped(stage, reason) => {
                    stopped = (stage, reason);
                    break;
                }
                Round::Kept(edits) => {
                    if edits.iter().any(|edit| edit.key.starts_with("canonical:")) {
                        #[cfg(target_os = "linux")]
                        if adopted.is_empty()
                            && let [edit] = edits.as_slice()
                            && edit.key == super::CANONICAL_AGENTS
                            && edit.component == Component::SystemPrompt
                            && let super::Op::Set(after) = &edit.op
                            && let Some((roots, repository, before)) = &canonical
                        {
                            let roots_owned = (*roots).clone();
                            let repository_owned = (*repository).clone();
                            let before_bytes = before.as_bytes().to_vec();
                            let after_bytes = after.as_bytes().to_vec();
                            let result = crate::exec::spawn_blocking(move || {
                                super::resources::validate(
                                    &roots_owned,
                                    super::resources::Proposal {
                                        repository: &repository_owned,
                                        scope: super::approvals::Scope::User,
                                        path: "AGENTS.md",
                                        before: &before_bytes,
                                        after: &after_bytes,
                                    },
                                )
                            })
                            .await
                            .unwrap_or_else(|error| Err(Error::Unavailable(error.to_string())));
                            let reason = match result {
                                Ok(()) => "canonical-awaiting-operator",
                                Err(Error::Denied(_)) => "canonical-approval-required",
                                Err(Error::Conflict(_)) => "canonical-conflict",
                                Err(_) => "canonical-unavailable",
                            };
                            let task = run.task.clone();
                            let lessons = run.lessons.clone();
                            return Ok(self.skipped(
                                Some(run),
                                &task,
                                Stage::Adopt,
                                reason,
                                origin,
                                &lessons,
                            ));
                        }
                        let task = run.task.clone();
                        let lessons = run.lessons.clone();
                        return Ok(self.skipped(
                            Some(run),
                            &task,
                            Stage::Adopt,
                            "canonical-unsupported",
                            origin,
                            &lessons,
                        ));
                    }
                    let harness = rules::admit(&run.ceiling, &working.harness, &edits)?;
                    adopted.extend(edits);
                    working = Version {
                        id: rules::identify(Some(&head.id), &harness),
                        parent: Some(head.id.clone()),
                        harness,
                        edits: adopted.clone(),
                        created_at: (self.clock)(),
                        task: run.task.session.as_lossless().as_str().map(str::to_owned),
                    };
                }
            }
        }
        let task = run.task.clone();
        let lessons = run.lessons.clone();
        if adopted.is_empty() {
            return Ok(self.skipped(Some(run), &task, stopped.0, stopped.1, origin, &lessons));
        }
        if let Some(items) = working.harness.items.get_mut(&Component::SystemPrompt) {
            items.retain(|item| item.key != super::CANONICAL_AGENTS);
            if items.is_empty() {
                working.harness.items.remove(&Component::SystemPrompt);
            }
        }
        working.id = rules::identify(working.parent.as_ref(), &working.harness);
        if working.harness == origin.harness {
            return Ok(self.skipped(
                Some(run),
                &task,
                Stage::Adopt,
                "no-change",
                origin,
                &lessons,
            ));
        }
        match self.parts.versions.publish(working.clone(), &head.id).await {
            Ok(()) => {
                if let Some(composition) = run.composition.take() {
                    self.compositions
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(run.task.session.clone(), composition);
                }
                self.emit(
                    &task.session,
                    Stage::Adopt,
                    Detail::Adopted {
                        version: working.id.clone(),
                        parent: head.id,
                    },
                );
                Ok(Prepared {
                    version: working,
                    adopted,
                    baseline: run.baseline,
                    probes: run.probes,
                    lessons,
                })
            }
            Err(Error::Conflict(reason)) => Ok(self.skipped(
                Some(run),
                &task,
                Stage::Adopt,
                format!("conflict: {reason}"),
                origin,
                &lessons,
            )),
            Err(error) => Err(error),
        }
    }

    async fn round(&self, run: &mut Run, base: &Version) -> Result<Round, Error> {
        let left = run.left();
        if exhausted(&left) {
            let pairing = Pairing {
                base,
                baseline: None,
                finding: "missing-baseline",
            };
            self.record_comparison(
                run,
                &pairing,
                "candidate",
                vec![],
                vec![],
                "budget-exhausted",
            )
            .await;
            return Ok(Round::Stopped(Stage::Probe, "budget-exhausted"));
        }
        let (baseline, replay) = match self
            .parts
            .prober
            .baseline(&run.task, &base.harness, left)
            .await
        {
            Ok(replay) => replay,
            Err(error) => {
                let pairing = Pairing {
                    base,
                    baseline: None,
                    finding: "missing-baseline",
                };
                self.record_comparison(
                    run,
                    &pairing,
                    "candidate",
                    vec![],
                    vec![],
                    "baseline-unavailable",
                )
                .await;
                return Err(error);
            }
        };
        run.spent.tokens = run
            .spent
            .tokens
            .saturating_add(baseline.tokens.unwrap_or(left.tokens));
        run.spent.latency_ms = run.spent.latency_ms.saturating_add(baseline.latency_ms);
        let observed_failure = run.lessons.iter().any(|lesson| {
            lesson.basis == Basis::Observed
                && lesson.strategy == Strategy::Failure
                && lesson
                    .evidence
                    .iter()
                    .any(|evidence| is_settled_reference(evidence))
        });
        let insufficient = self.insufficient(&baseline) || observed_failure;
        let pairing = Pairing {
            base,
            baseline: Some(&baseline),
            finding: if baseline.tokens.is_none()
                || baseline.latency_ms > left.latency_ms
                || baseline.tokens.is_some_and(|tokens| tokens > left.tokens)
                || (!matches!(baseline.outcome, Outcome::Completed)
                    && self.parts.prober.basis() == EvaluationBasis::DryRun)
            {
                "missing-baseline"
            } else if observed_failure {
                "settled-observation"
            } else if insufficient {
                "baseline-insufficient"
            } else {
                "baseline-screening"
            },
        };
        self.emit(
            &run.task.session,
            Stage::Baseline,
            Detail::Baseline {
                signals: signals(&baseline),
                insufficient,
            },
        );
        run.baseline.get_or_insert_with(|| baseline.clone());
        if pairing.finding == "missing-baseline" {
            self.record_comparison(
                run,
                &pairing,
                "candidate",
                vec![],
                vec![],
                "baseline-unavailable",
            )
            .await;
            return Ok(Round::Stopped(Stage::Baseline, "baseline-unavailable"));
        }
        if self.settings.mode == Mode::Adaptive && !insufficient {
            self.record_comparison(
                run,
                &pairing,
                "candidate",
                vec![],
                vec![],
                "baseline-sufficient",
            )
            .await;
            return Ok(Round::Stopped(Stage::Baseline, "baseline-sufficient"));
        }
        let proposed = match self
            .parts
            .proposer
            .propose(&run.task, base, &baseline, run.prior(), self.settings.steps)
            .await
        {
            Ok(proposed) => proposed,
            Err(error) => {
                let reason = match error {
                    Error::Invalid(_) => "proposal-invalid",
                    _ => "proposal-unavailable",
                };
                self.record_comparison(run, &pairing, "candidate", vec![], vec![], reason)
                    .await;
                self.emit(
                    &run.task.session,
                    Stage::Propose,
                    Detail::Skipped(reason.into()),
                );
                return Err(error);
            }
        };
        let proposed_count = proposed.len();
        let candidates = screen(proposed, base, &run.ceiling, self.settings.steps);
        self.emit(
            &run.task.session,
            Stage::Propose,
            Detail::Proposed {
                candidates: candidates.len(),
            },
        );
        if candidates.is_empty() {
            let reason = if proposed_count == 0 {
                "no-candidate"
            } else {
                "no-admitted-candidate"
            };
            self.record_comparison(run, &pairing, "candidate", vec![], vec![], reason)
                .await;
            return Ok(Round::Stopped(Stage::Propose, "no-candidates"));
        }
        let Probes {
            eligible: probed,
            executions,
            receipts,
        } = self.probe(run, &replay, candidates).await;
        let result = if probed.is_empty() {
            "no-eligible-pair"
        } else {
            "eligible-pairs"
        };
        self.record_comparison(run, &pairing, "candidate", receipts, vec![], result)
            .await;
        if probed.is_empty() {
            run.probes.extend(executions);
            return Ok(Round::Stopped(Stage::Probe, "no-probe-results"));
        }
        let proposal = match self
            .parts
            .proposer
            .compose(
                &run.task,
                base,
                &baseline,
                &executions,
                &probed,
                run.prior(),
            )
            .await
        {
            Ok(proposal) => proposal,
            Err(error) => {
                self.record_comparison(
                    run,
                    &pairing,
                    "verification",
                    vec![],
                    vec![],
                    "composition-unavailable",
                )
                .await;
                return Err(error);
            }
        };
        let (mut kept, mut dropped) = judge(&proposal, &probed, &run.ceiling, &base.harness);
        run.probes.extend(executions.iter().cloned());
        let verification = if kept.is_empty() {
            self.record_comparison(run, &pairing, "verification", vec![], vec![], "no-contrast")
                .await;
            None
        } else {
            Some(
                self.verify(run, &pairing, &replay, &kept, &probed, &executions)
                    .await?,
            )
        };
        if let Some(reason) = verification.filter(|result| *result != "fixture-verified") {
            dropped.extend(kept.drain(..).map(|edit| (edit, reason.into())));
        }
        self.emit(
            &run.task.session,
            Stage::Compose,
            Detail::Composed {
                kept: kept.len(),
                dropped: dropped.len(),
            },
        );
        let composition = run.composition.get_or_insert_with(|| Composition {
            kept: Vec::new(),
            dropped: Vec::new(),
            contrasts: Vec::new(),
        });
        composition.kept.extend(kept.iter().cloned());
        composition.dropped.extend(dropped);
        if !kept.is_empty() {
            composition.contrasts.extend(
                proposal
                    .contrasts
                    .into_iter()
                    .filter(|contrast| kept.contains(&contrast.edit)),
            );
        }
        Ok(
            if let Some(reason) = verification.filter(|result| *result != "fixture-verified") {
                Round::Stopped(Stage::Compose, reason)
            } else if kept.is_empty() {
                Round::Stopped(Stage::Compose, "no-improvement")
            } else {
                Round::Kept(kept)
            },
        )
    }

    async fn verify(
        &self,
        run: &mut Run,
        pairing: &Pairing<'_>,
        replay: &Replay,
        edits: &[Edit],
        sources: &[Candidate],
        executions: &[Execution],
    ) -> Result<&'static str, Error> {
        let base = pairing.base;
        let baseline = pairing.baseline.expect("verification has a baseline");
        let harness = rules::admit(&run.ceiling, &base.harness, edits)?;
        let parents = sources
            .iter()
            .filter(|candidate| candidate.edits.iter().any(|edit| edits.contains(edit)))
            .map(|candidate| run.candidate_id(candidate))
            .collect();
        let reusable = if self.verify_composition {
            None
        } else {
            sources
                .iter()
                .find(|candidate| candidate.harness == harness)
                .and_then(|candidate| {
                    executions
                        .iter()
                        .find(|execution| execution.candidate == candidate.id)
                        .map(|execution| (candidate.clone(), execution.clone()))
                })
        };
        let candidate = Candidate {
            id: format!("verify-{}", rules::identify(Some(&base.id), &harness).0),
            origin: super::Origin::General,
            base: base.id.clone(),
            harness,
            edits: edits.to_vec(),
        };
        let (confirmation, reprobed) = if let Some((candidate, execution)) = reusable {
            let id = run.candidate_id(&candidate);
            (
                Probes {
                    eligible: vec![candidate],
                    executions: vec![execution.clone()],
                    receipts: vec![Receipt {
                        id,
                        execution: Some(execution),
                        eligibility: "eligible",
                    }],
                },
                false,
            )
        } else {
            (self.probe(run, replay, vec![candidate]).await, true)
        };
        let Probes {
            eligible,
            executions,
            receipts,
        } = confirmation;
        let result = if eligible.is_empty() {
            "verification-failed"
        } else if self.parts.prober.basis() == EvaluationBasis::DryRun {
            let verdict = self
                .parts
                .proposer
                .compose(
                    &run.task,
                    base,
                    baseline,
                    &executions,
                    &eligible,
                    run.prior(),
                )
                .await;
            match verdict {
                Ok(verdict) => {
                    let (kept, _) = judge(&verdict, &eligible, &run.ceiling, &base.harness);
                    if edits.iter().all(|edit| kept.contains(edit))
                        && verdict
                            .contrasts
                            .iter()
                            .filter(|contrast| edits.contains(&contrast.edit))
                            .all(|contrast| contrast.worse.is_empty())
                    {
                        "advisory-only"
                    } else {
                        "verification-failed"
                    }
                }
                Err(_) => "verification-unavailable",
            }
        } else {
            match self.parts.prober.fixture_outcome(baseline, &executions[0]) {
                Some(FixtureOutcome::Improved) => "fixture-verified",
                Some(FixtureOutcome::NotImproved) => "fixture-not-improved",
                None => "verification-unavailable",
            }
        };
        self.record_comparison(run, pairing, "verification", receipts, parents, result)
            .await;
        if reprobed {
            run.probes.extend(executions);
        }
        Ok(result)
    }

    async fn probe(&self, run: &mut Run, replay: &Replay, candidates: Vec<Candidate>) -> Probes {
        let concurrency = if self.settings.mode == Mode::Sequential {
            1
        } else {
            self.settings.max_concurrency.max(1)
        };
        let mut probes = Probes::default();
        for chunk in candidates.chunks(concurrency) {
            let left = run.left();
            let share = Budget {
                tokens: left.tokens / chunk.len() as u64,
                ..left
            };
            if share.tokens == 0 || left.latency_ms == 0 {
                if run.comparison.is_some() {
                    probes
                        .receipts
                        .extend(chunk.iter().map(|candidate| Receipt {
                            id: run.candidate_id(candidate),
                            execution: None,
                            eligibility: "not-probed-budget",
                        }));
                }
                continue;
            }
            let results = join_all(
                chunk
                    .iter()
                    .map(|candidate| self.parts.prober.probe(&run.task, candidate, replay, share))
                    .collect(),
            )
            .await;
            let mut slowest = 0;
            for (candidate, result) in chunk.iter().zip(results) {
                let (outcome, tokens, latency_ms) = match &result {
                    Ok(execution) if execution.candidate == candidate.id => (
                        label(&execution.outcome),
                        execution.tokens.unwrap_or_default(),
                        execution.latency_ms,
                    ),
                    Ok(execution) => (
                        format!("mismatched-execution: {}", execution.candidate),
                        execution.tokens.unwrap_or_default(),
                        execution.latency_ms,
                    ),
                    Err(error) => (format!("error: {error}"), 0, 0),
                };
                self.emit(
                    &run.task.session,
                    Stage::Probe,
                    Detail::Probed {
                        candidate: candidate.id.clone(),
                        outcome,
                        tokens,
                        latency_ms,
                    },
                );
                let (paired, eligibility) = match &result {
                    Ok(execution) if execution.candidate != candidate.id => {
                        (None, "mismatched-execution")
                    }
                    Ok(execution) if execution.tokens.is_none() => (None, "missing-measurement"),
                    Ok(execution)
                        if execution.tokens.is_some_and(|tokens| tokens > share.tokens)
                            || execution.latency_ms > share.latency_ms =>
                    {
                        (Some(execution), "over-budget")
                    }
                    Ok(execution) if !matches!(execution.outcome, Outcome::Completed) => {
                        (Some(execution), "not-completed")
                    }
                    Ok(execution) => (Some(execution), "eligible"),
                    Err(_) => (None, "probe-failed"),
                };
                if run.comparison.is_some() {
                    probes.receipts.push(Receipt {
                        id: run.candidate_id(candidate),
                        execution: paired.cloned(),
                        eligibility,
                    });
                }
                if let Ok(execution) = result {
                    run.spent.tokens = run
                        .spent
                        .tokens
                        .saturating_add(execution.tokens.unwrap_or(share.tokens));
                    slowest = slowest.max(execution.latency_ms);
                    if execution.candidate == candidate.id {
                        if eligibility == "eligible" {
                            probes.eligible.push(candidate.clone());
                        }
                        probes.executions.push(execution);
                    }
                }
            }
            run.spent.latency_ms = run.spent.latency_ms.saturating_add(slowest);
        }
        probes
    }

    fn insufficient(&self, execution: &Execution) -> bool {
        !matches!(execution.outcome, Outcome::Completed)
            || signals(execution) as usize >= self.settings.min_signals
    }

    async fn learn(&self, task: Task, completion: Completion) -> Result<Reflection, Error> {
        let none = Reflection {
            experiences: Vec::new(),
        };
        if self.settings.mode == Mode::Disabled {
            return Ok(none);
        }
        let composition = self
            .compositions
            .lock()
            .map_err(|_| Error::Unavailable("composition store poisoned".into()))?
            .remove(&task.session);
        let completed = matches!(completion.execution.outcome, Outcome::Completed);
        if self.settings.mode == Mode::Adaptive
            && completed
            && !completion.observation.has_evidence()
        {
            return Ok(none);
        }
        let lessons = self
            .parts
            .experiences
            .recall(&task, self.settings.recall_limit)
            .await
            .unwrap_or_default();
        let drafts = self
            .parts
            .proposer
            .reflect(&task, &completion, composition.as_ref(), &lessons)
            .await?;
        let mut recorded = Vec::new();
        for draft in drafts {
            let Some(experience) = normalize(draft, completed, &completion.observation) else {
                continue;
            };
            match self.parts.experiences.record(experience.clone()).await {
                Ok(()) => recorded.push(experience),
                Err(Error::Invalid(_)) => {}
                Err(error) => return Err(error),
            }
        }
        if !recorded.is_empty() {
            self.emit(
                &task.session,
                Stage::Adopt,
                Detail::Reflected {
                    experiences: recorded.iter().map(|e| e.id.clone()).collect(),
                },
            );
        }
        Ok(Reflection {
            experiences: recorded,
        })
    }

    async fn revert(&self, to: VersionId) -> Result<Version, Error> {
        let current = self.parts.versions.current().await?;
        if current.id == to {
            return Ok(current);
        }
        let target = self
            .parts
            .versions
            .get(&to)
            .await?
            .ok_or_else(|| Error::Invalid(format!("unknown version {}", to.0)))?;
        self.parts
            .versions
            .publish(target.clone(), &current.id)
            .await?;
        if let Some(session) = current
            .task
            .and_then(|task| session::Id::new(task.as_str()).ok())
        {
            self.emit(
                &session,
                Stage::Adopt,
                Detail::RolledBack {
                    from: current.id,
                    to: target.id.clone(),
                },
            );
        }
        Ok(target)
    }
}

impl Controller for Engine {
    fn prepare(&self, task: Task, ceiling: Ceiling) -> Pending<'_, Prepared> {
        Box::pin(self.run(task, ceiling))
    }

    fn reflect(&self, task: Task, completion: Completion) -> Pending<'_, Reflection> {
        Box::pin(self.learn(task, completion))
    }

    fn current(&self) -> Pending<'_, Version> {
        self.parts.versions.current()
    }

    fn rollback(&self, to: VersionId) -> Pending<'_, Version> {
        Box::pin(self.revert(to))
    }
}

fn exhausted(budget: &Budget) -> bool {
    budget.tokens == 0 || budget.latency_ms == 0
}

fn signals(execution: &Execution) -> u32 {
    execution
        .signals
        .iter()
        .fold(0, |total, (_, count)| total.saturating_add(*count))
}

fn label(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Completed => "completed".into(),
        Outcome::Failed(reason) => format!("failed: {reason}"),
        Outcome::Abstained => "abstained".into(),
        Outcome::Exhausted => "exhausted".into(),
    }
}

fn screen(
    proposed: Vec<Candidate>,
    base: &Version,
    ceiling: &Ceiling,
    limit: usize,
) -> Vec<Candidate> {
    let mut seen = BTreeSet::new();
    let mut revisions = BTreeSet::new();
    proposed
        .into_iter()
        .take(limit)
        .filter(|candidate| {
            candidate.base == base.id
                && !candidate.edits.is_empty()
                && !candidate.id.trim().is_empty()
                && (candidate.edits.len() == 1
                    || candidate
                        .edits
                        .iter()
                        .all(|edit| !edit.key.starts_with("canonical:")))
                && seen.insert(candidate.id.clone())
        })
        .filter_map(|mut candidate| {
            candidate.harness = rules::admit(ceiling, &base.harness, &candidate.edits).ok()?;
            (candidate.harness != base.harness
                && revisions.insert(rules::identify(Some(&base.id), &candidate.harness).0))
            .then_some(candidate)
        })
        .collect()
}

fn judge(
    proposal: &Composition,
    probed: &[Candidate],
    ceiling: &Ceiling,
    base: &super::Harness,
) -> (Vec<Edit>, Vec<(Edit, String)>) {
    let mut dropped = proposal.dropped.clone();
    let mut kept = Vec::new();
    let mut harness = base.clone();
    for edit in &proposal.kept {
        let refusal = if !probed
            .iter()
            .any(|candidate| candidate.edits.contains(edit))
        {
            Some("not-probed".to_owned())
        } else if !proposal.contrasts.iter().any(|contrast| {
            contrast.edit == *edit
                && !contrast.better.is_empty()
                && !contrast.observation.trim().is_empty()
        }) {
            Some("no-contrast-evidence".to_owned())
        } else {
            rules::authorize(ceiling, &harness, edit)
                .err()
                .map(|error| error.to_string())
        };
        match refusal {
            Some(reason) => dropped.push((edit.clone(), reason)),
            None => {
                harness = rules::apply(&harness, std::slice::from_ref(edit));
                kept.push(edit.clone());
            }
        }
    }
    if let Err(error) = rules::admit(ceiling, base, &kept) {
        dropped.extend(kept.drain(..).map(|edit| (edit, error.to_string())));
    }
    (kept, dropped)
}

fn slug(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .take(ID_CHARS)
        .collect::<String>()
        .trim_end_matches('-')
        .to_owned()
}

fn normalize(
    mut experience: Experience,
    completed: bool,
    observation: &Observation,
) -> Option<Experience> {
    experience.cue = experience.cue.trim().to_owned();
    experience.lesson = experience.lesson.trim().to_owned();
    if experience.cue.is_empty() || experience.lesson.is_empty() {
        return None;
    }
    if experience.strategy == Strategy::Success && !completed {
        return None;
    }
    let id = slug(&experience.id);
    experience.id = if id.is_empty() {
        format!("exp-{}", &sha256(&experience.cue)[..12])
    } else {
        id
    };
    experience.evidence = settled_citations(&experience.evidence, observation);
    experience.confidence = if experience.confidence.is_finite() {
        experience.confidence.clamp(0.0, 1.0)
    } else {
        0.0
    };
    experience.basis = if experience.evidence.is_empty() {
        Basis::Assumed
    } else {
        Basis::Observed
    };
    if experience.basis == Basis::Assumed {
        experience.confidence = experience.confidence.min(ASSUMED_CONFIDENCE);
    }
    Some(experience)
}

fn settled_citations(cited: &[String], observation: &Observation) -> Vec<String> {
    if !observation.has_evidence() {
        return Vec::new();
    }
    let references = observation.references();
    let mut kept: Vec<String> = Vec::new();
    for item in cited {
        if references.contains(item) && !kept.contains(item) {
            kept.push(item.clone());
        }
    }
    if kept.iter().any(|reference| is_settled_reference(reference)) {
        kept
    } else {
        Vec::new()
    }
}

fn is_settled_reference(reference: &str) -> bool {
    ["tool:", "goal:", "error:"]
        .iter()
        .any(|prefix| reference.starts_with(prefix))
}

async fn join_all<'a, T>(mut pending: Vec<Pending<'a, T>>) -> Vec<Result<T, Error>> {
    let mut done: Vec<Option<Result<T, Error>>> = pending.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut waiting = false;
        for (future, slot) in pending.iter_mut().zip(done.iter_mut()) {
            if slot.is_none() {
                match Pin::new(&mut *future).poll(cx) {
                    Poll::Ready(value) => *slot = Some(value),
                    Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    done.into_iter().flatten().collect()
}
