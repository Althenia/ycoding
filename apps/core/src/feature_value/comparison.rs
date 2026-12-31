use super::{count, row};
use crate::{
    harness::ledger::{Comparison, TrialCounts},
    session::refinement::{self, Probe, Stop, Summary},
};
use ycoding_schema::{
    feature_value::{Arm, Row},
    schema::Finite,
};

fn lesson_arm(name: &str, counts: TrialCounts) -> Option<Arm> {
    Some(Arm {
        name: name.into(),
        observations: count(counts.families)?,
        attempted: count(counts.attempted)?,
        exposed: count(counts.delivered)?,
        unknown: count(counts.unknown)?,
        verified: None,
        failed: None,
        cancelled: None,
        pending: count(counts.pending),
        confirmed: count(counts.confirmed),
        rejected: count(counts.rejected),
        ambiguous: count(counts.ambiguous),
        timed_out: count(counts.timed_out),
        evicted: count(counts.evicted),
        recurring: count(counts.recurring),
        path_failures: count(counts.path_failures),
    })
}

pub fn lesson_comparison(comparison: &Comparison) -> Option<Row> {
    let (offered, withheld) = (comparison.offered, comparison.withheld);
    let families = offered.families.checked_add(withheld.families)?;
    if families == 0 && comparison.excluded == 0 && !comparison.incomplete {
        return None;
    }
    let mut value = row(
        "learning.comparison",
        "randomized_assignment",
        "session_family",
        format!(
            "24 h follow-up. Eligible and assigned count lesson slots; outcomes count distinct assigned families, including non-delivery. {} exclusions. Offered/withheld: assignments {}/{}, aborted {}/{}, superseded {}/{}, retried {}/{}. A confirmed control opportunity is not exposure. Tool recurrence and path failures are separate; neither measures task success.",
            comparison.excluded,
            offered.assignments,
            withheld.assignments,
            offered.aborted,
            withheld.aborted,
            offered.superseded,
            withheld.superseded,
            offered.retried,
            withheld.retried,
        ),
    )?;
    value.observations = count(families);
    value.eligible = count(comparison.eligible);
    value.assigned = count(offered.assignments.checked_add(withheld.assignments)?);
    value.attempted = count(offered.attempted.checked_add(withheld.attempted)?);
    value.exposed = count(offered.delivered);
    value.overlap = count(comparison.overlap);
    value.pending = count(offered.pending.checked_add(withheld.pending)?);
    value.unknown = count(offered.unknown.checked_add(withheld.unknown)?);
    value.arms = Some(vec![
        lesson_arm("offered", offered)?,
        lesson_arm("withheld", withheld)?,
    ]);
    let reason = if comparison.incomplete || offered.unknown != 0 || withheld.unknown != 0 {
        value.status = "partial".into();
        "incomplete_follow_up"
    } else if families == 0 {
        value.status = "ineligible".into();
        "no_fitting_assignment"
    } else if offered.families == 0 || withheld.families == 0 {
        "missing_comparison_arm"
    } else if comparison.overlap != 0 {
        "overlapping_lessons"
    } else {
        "no_verified_task_outcome"
    };
    value.reason = Some(reason.into());
    value.uncertainty = Some(
        "No verified task-success endpoint; missing follow-up cannot count as success.".into(),
    );
    Some(value)
}

fn held_out_arm(name: &str, probe: &Probe) -> Option<Arm> {
    let confirmed = probe.receipt.is_some() && probe.attempts == 1 && probe.stop.is_none();
    let verified = probe.verified.filter(|_| confirmed);
    Some(Arm {
        name: name.into(),
        observations: count(1)?,
        attempted: count(u64::from(probe.attempts > 0))?,
        exposed: count(u64::from(confirmed && !probe.guidance.is_empty()))?,
        unknown: count(u64::from(verified.is_none()))?,
        verified: verified.and_then(|ok| count(u64::from(ok))),
        failed: verified.and_then(|ok| count(u64::from(!ok))),
        cancelled: count(u64::from(probe.stop == Some(Stop::Cancelled))),
        pending: None,
        confirmed: count(u64::from(confirmed)),
        rejected: None,
        ambiguous: None,
        timed_out: None,
        evicted: None,
        recurring: None,
        path_failures: None,
    })
}

pub(super) fn verified_comparison(
    summary: &crate::session::runner::success::Summary,
) -> Option<Row> {
    let mut value = row(
        "learning.verified",
        "observed",
        "session_family",
        format!(
            "Learning · local acceptance v1. {}/{} latest eligible checks had complete first-pass results ({} tests, {} actions). {} comparable families, {} lookup opportunities. History observed for {}: {} attempts, {} scans, {} reuses, {} missing ranges, {} bytes. Receipt-first v1: {} planned, {} followed, {} unknown. No guidance sent. Not a measure of benefit.",
            summary.verified,
            summary.tasks,
            summary.tests,
            summary.actions,
            summary.comparable,
            summary.opportunities,
            summary.known,
            summary.searches,
            summary.scans,
            summary.reused,
            summary.ranges,
            summary.bytes,
            summary.planned,
            summary.followed,
            summary.unobserved
        ),
    )?;
    value.observations = count(summary.tasks);
    value.eligible = value.observations;
    value.verified = count(summary.verified);
    value.unknown = count(summary.tasks - summary.verified);
    value.task_class = Some("named_local_checks".into());
    value.uncertainty=Some("Observational, one result per root. Incomplete checks remain unknown. No strategy or policy promoted.".into());
    value.reason = Some("no_paired_control".into());
    Some(value)
}

pub fn discovery_comparison(cycle: &refinement::Cycle) -> Option<Row> {
    use std::fmt::Write;

    let incumbent = &cycle.incumbent;
    let transfer = &cycle.transfer_control;
    let evaluation = &cycle.evaluation_control;
    let mut checks = vec![&cycle.baseline, transfer, evaluation];
    let mut comparison = String::new();
    for run in std::iter::once(incumbent).chain(&cycle.challenger) {
        checks.extend([&run.probe, &run.composed, &run.transfer, &run.evaluation]);
        let calls = transfer.calls as i128 + evaluation.calls as i128
            - run.transfer.calls as i128
            - run.evaluation.calls as i128;
        let bytes = transfer.bytes as i128 + evaluation.bytes as i128
            - run.transfer.bytes as i128
            - run.evaluation.bytes as i128;
        let micros = i128::from(transfer.micros) + i128::from(evaluation.micros)
            - i128::from(run.transfer.micros)
            - i128::from(run.evaluation.micros);
        write!(
            comparison,
            "{:?} tested {:?}. Transfer {} → {} calls; validation {} → {}. Control minus {:?} on later checks: {calls} calls, {bytes} bytes, {micros} μs. Net {} calls, {} μs after probes and composition. ",
            run.policy,
            run.proposal,
            transfer.calls,
            run.transfer.calls,
            evaluation.calls,
            run.evaluation.calls,
            run.policy,
            run.later_net_calls,
            run.later_net_micros,
        )
        .ok()?;
    }
    if cycle.challenger.is_none() {
        comparison.push_str("No challenger assigned. ");
    }
    let calls = checks.iter().map(|m| m.calls as u128).sum::<u128>();
    let bytes = checks.iter().map(|m| m.bytes as u128).sum::<u128>();
    let micros = checks.iter().map(|m| u128::from(m.micros)).sum::<u128>();
    let mut value = row(
        "learning.discovery",
        "local_paired",
        "source_check",
        format!(
            "Learning · {:?} · {}. Batch independent lookups. {comparison}Experiment {calls} calls, {bytes} bytes, {micros} μs across {}/{} checks. Independent verifier {} μs. Whole cycle {} μs. Model {} calls, {} added tokens, {} μUSD. Retained {:?}; next {:?}. Isolated Git only. No live change.",
            cycle.choice,
            cycle.revision.get(..12)?,
            cycle.probes,
            cycle.limit,
            cycle.verifier_micros,
            cycle.elapsed_micros,
            cycle.provider_calls,
            cycle.added_tokens,
            cycle.provider_spend_microusd,
            cycle.retained_policy,
            cycle.next
        ),
    )?;
    let passed = checks.iter().filter(|m| m.verified).count();
    value.observations = count(checks.len() as u64);
    value.attempted = value.observations;
    value.verified = count(passed as u64);
    value.failed = count((checks.len() - passed) as u64);
    value.task_class = Some("committed_source_checks".into());
    value.reason = Some(cycle.reason.as_str().into());
    value.uncertainty=Some("One untouched evaluation task per policy; no general benefit established. Net excludes shared verification and setup.".into());
    Some(value)
}

pub fn trial_comparison(summary: &Summary) -> Option<Row> {
    if summary.discovery.is_some() {
        return None;
    }
    let mut held_out = summary.probes.iter().filter(|probe| {
        matches!(
            probe.arm,
            refinement::Arm::HeldOutBaseline | refinement::Arm::HeldOutComposed
        )
    });
    let first = held_out.next();
    let second = held_out.next();
    let pair = first.zip(second).and_then(|(a, b)| match (a.arm, b.arm) {
        (refinement::Arm::HeldOutBaseline, refinement::Arm::HeldOutComposed) => Some((a, b)),
        (refinement::Arm::HeldOutComposed, refinement::Arm::HeldOutBaseline) => Some((b, a)),
        _ => None,
    });
    let stopped = summary.stop.map(|reason| reason.to_string());
    let mut value = row(
        "service.harness_trial",
        "paired_holdout",
        "held_out_task",
        format!(
            "Repository-scoped rebuild verification. {} recorded probes, {} attempts, {} ms elapsed. All probe costs include failures and exploration; no ordinary chat outcomes. {}.",
            summary.probes.len(),
            summary.attempts,
            summary.elapsed_ms,
            if summary.incumbent_retained {
                "Incumbent retained"
            } else {
                "Candidate under review"
            },
        ),
    )?;
    value.task_class = Some("workspace_rebuild".into());
    value.physical = count(u64::from(summary.attempts));
    value.uncertainty =
        Some("One paired task cannot establish improvement on future tasks.".into());
    if summary.attempts > 0
        && summary.in_flight == 0
        && let Some(amount) = summary.cost_microusd.filter(|cost| *cost >= 0)
    {
        value.known_cost = Finite::new(amount as f64 / 1_000_000.0).ok();
        value.cost_basis = Some("all_probe_catalog_estimates".into());
    }
    value.observations = count(u64::from(first.is_some()));
    value.pending = count(u64::from(summary.finished_ms.is_none()));
    value.cancelled = count(u64::from(summary.stop == Some(Stop::Cancelled)));
    let valid_pair = pair.filter(|(base, candidate)| {
        held_out.next().is_none()
            && base.receipt.as_ref().is_some_and(|id| !id.is_empty())
            && base.receipt != candidate.receipt
            && candidate.receipt.as_ref().is_some_and(|id| !id.is_empty())
            && base.guidance.is_empty()
            && !candidate.guidance.is_empty()
            && candidate.guidance == summary.guidance
            && summary.task_id != summary.held_out_id
    });
    let Some((base, candidate)) = valid_pair else {
        value.status = if first.is_none() && summary.finished_ms.is_some() {
            "no_observations"
        } else {
            "partial"
        }
        .into();
        value.reason = Some(stopped.as_deref().unwrap_or("missing_distinct_pair").into());
        value.unknown = value.observations;
        return Some(value);
    };
    let baseline = held_out_arm("baseline", base)?;
    let composed = held_out_arm("composed", candidate)?;
    let verified = baseline.verified.zip(composed.verified);
    value.arms = Some(vec![baseline, composed]);
    if !summary.held_out_fresh
        || summary.model_key.is_empty()
        || summary.task_id.is_empty()
        || summary.held_out_id.is_empty()
        || summary.snapshot.is_empty()
        || summary.stop.is_some()
        || summary.in_flight != 0
        || summary.finished_ms.is_none()
        || value.known_cost.is_none()
        || summary.tokens.is_none()
        || verified.is_none()
    {
        value.status = if summary.held_out_fresh {
            "partial"
        } else {
            "stale"
        }
        .into();
        value.reason = Some(
            stopped
                .as_deref()
                .unwrap_or(if summary.held_out_fresh {
                    "incomplete_receipts"
                } else {
                    "reused_holdout"
                })
                .into(),
        );
        value.unknown = count(1);
        return Some(value);
    }
    let (baseline, composed) = verified?;
    value.verified = Some(composed);
    value.failed = count(u64::from(composed.get() == 0));
    value.unknown = count(0);
    value.effect = Finite::new((composed.get() - baseline.get()) as f64).ok();
    if composed.get() > 0 {
        value.cost_per_verified = value.known_cost;
    }
    value.reason = Some("single_pair".into());
    Some(value)
}
