use super::{Arm, Limits, Mode, Prior, Probe, Runtime, Stop, Summary};
use crate::{
    resources::decision::{
        engine::{
            CachePolicy, Confidence, DecisionRequest, EscalationPolicy, ExecutionPath, TypedAnswer,
            ValidatedAnswer,
        },
        operations::Operation,
    },
    tools::code_mode::Cancellation,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ycoding_schema::ObjectEncoder;

pub(super) const SYSTEM: &str = "Plan a Rust workspace rebuild using the supplied local dependency graph. Rebuild only the changed package and every direct and transitive dependent. Affected dependencies must finish first. Each package takes one wave; place every package in its earliest possible wave with unlimited parallel jobs. Return only a JSON array of waves, each a nonempty array of package IDs sorted numerically ascending, with no prose.";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Guidance {
    Checklist,
    CrossCheck,
    ReverseDependencies,
    ParallelFrontier,
}

impl Guidance {
    pub(super) const ALL: [Self; 4] = [
        Self::Checklist,
        Self::CrossCheck,
        Self::ReverseDependencies,
        Self::ParallelFrontier,
    ];

    pub fn text(self) -> &'static str {
        match self {
            Self::Checklist => {
                "Before finalizing, check coverage, duplicates, ordering, and the exact requested output format."
            }
            Self::CrossCheck => {
                "Check your plan independently from the end back to the start. Correct discrepancies before returning it."
            }
            Self::ReverseDependencies => {
                "Index each dependency by its consumers. Follow those reverse edges from the changed package until the affected set stops growing."
            }
            Self::ParallelFrontier => {
                "Among affected packages, remove all currently ready nodes together. Unlock dependents only when that whole wave has completed."
            }
        }
    }

    pub(super) fn arm(self) -> Arm {
        match self {
            Self::Checklist | Self::CrossCheck => Arm::General,
            Self::ReverseDependencies | Self::ParallelFrontier => Arm::Domain,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Proposal {
    pub version: u32,
    pub component: Arm,
    pub delta: Guidance,
    pub hypothesis: String,
    pub predicted_benefit: String,
    pub risk: String,
    pub expires_ms: i64,
    pub depth: u32,
    pub prior: bool,
    pub supported: Option<bool>,
}

#[derive(Clone)]
pub(super) struct Variant {
    pub arm: Arm,
    pub guidance: Vec<Guidance>,
}

impl Variant {
    pub fn new(arm: Arm, guidance: &[Guidance]) -> Self {
        Self {
            arm,
            guidance: guidance.to_vec(),
        }
    }

    pub fn system(&self, limits: Limits) -> Result<String, Stop> {
        if self.guidance.len() > limits.max_items as usize
            || self
                .guidance
                .windows(2)
                .any(|pair| pair[0].arm() == pair[1].arm())
        {
            return Err(Stop::InvalidProposal);
        }
        let mut instruction = SYSTEM.to_owned();
        for delta in &self.guidance {
            if delta.text().len() > limits.max_item_bytes as usize {
                return Err(Stop::InvalidProposal);
            }
            instruction.push('\n');
            instruction.push_str(delta.text());
        }
        Ok(instruction)
    }

    pub fn held_out(&self) -> bool {
        matches!(self.arm, Arm::HeldOutBaseline | Arm::HeldOutComposed)
    }
}

pub(super) fn proposals(row: &Summary, prior: Option<&Prior>, baseline: &Probe) -> Vec<Proposal> {
    use Guidance::{Checklist, CrossCheck, ParallelFrontier, ReverseDependencies};
    let previous = prior.map_or(&[][..], |value| value.guidance.as_slice());
    let mut deltas = if baseline.verified == Some(true) {
        [Checklist, ParallelFrontier, CrossCheck, ReverseDependencies]
    } else {
        [CrossCheck, ReverseDependencies, Checklist, ParallelFrontier]
    };
    deltas.sort_by_key(|g| {
        (
            !previous.contains(g),
            prior.is_some_and(|p| p.rejected.contains(g)),
        )
    });
    let mut items = Vec::new();
    let mut counts = [0; 2];
    for delta in deltas
        .into_iter()
        .filter(|delta| delta.text().len() <= row.limits.max_item_bytes as usize)
    {
        let component = delta.arm();
        let family = usize::from(component == Arm::Domain);
        counts[family] += 1;
        let depth = if row.limits.mode == Mode::Parallel {
            counts[family]
        } else {
            items.len() as u32 + 1
        };
        let (hypothesis, benefit) = match delta {
            Checklist => (
                "An explicit final checklist catches omissions",
                "fewer missing or duplicated nodes",
            ),
            CrossCheck => (
                "A reverse review detects invalid dependencies",
                "fewer out-of-order waves",
            ),
            ReverseDependencies => (
                "A consumer index separates dependencies from dependents",
                "exact affected set",
            ),
            ParallelFrontier => (
                "Removing the full frontier avoids artificial serialization",
                "earliest safe rebuild waves",
            ),
        };
        items.push(Proposal {
            version: 1,
            component,
            delta,
            hypothesis: hypothesis.into(),
            predicted_benefit: benefit.into(),
            risk: "additional reasoning tokens and latency".into(),
            expires_ms: row.started_ms + 86_400_000,
            depth,
            prior: previous.contains(&delta),
            supported: None,
        });
    }
    items.sort_by_key(|item| item.depth);
    items
}

pub(super) fn with_delta(base: &[Guidance], delta: Guidance, max: u32) -> Vec<Guidance> {
    let mut next = base
        .iter()
        .copied()
        .filter(|g| g.arm() != delta.arm())
        .take(max.saturating_sub(1) as usize)
        .collect::<Vec<_>>();
    next.push(delta);
    next.sort_unstable();
    next
}

pub(super) fn improves(candidate: &Probe, incumbent: &Probe) -> bool {
    let (Some(new_tokens), Some(old_tokens), Some(new_cost), Some(old_cost)) = (
        candidate.tokens,
        incumbent.tokens,
        candidate.cost_microusd,
        incumbent.cost_microusd,
    ) else {
        return false;
    };
    candidate.verified == Some(true)
        && candidate.receipt.is_some()
        && incumbent.receipt.is_some()
        && candidate.stop.is_none()
        && incumbent.stop.is_none()
        && (incumbent.verified == Some(false)
            || (incumbent.verified == Some(true)
                && new_cost <= old_cost
                && new_tokens < old_tokens))
}

pub(super) async fn supported(
    runtime: &Runtime<'_>,
    candidate: &Probe,
    incumbent: &Probe,
    cancellation: &Cancellation,
) -> bool {
    let verified = improves(candidate, incumbent);
    let Some(engine) = runtime.decisions else {
        return verified;
    };
    let request = DecisionRequest {
        component: "harness.compare_rebuild",
        state: ObjectEncoder::new().optional("candidate", &candidate.verified)
            .optional("incumbent", &incumbent.verified).finish(),
        context: None,
        criteria: vec!["A verified recovery or fewer tokens at equal verified quality and no higher estimated spend.".into()],
        constraints: vec!["Missing evidence and ties retain the incumbent.".into()],
        questions: vec![Operation::Verify.question("supported", "Does this contrast support the delta in this trial?", Vec::new())],
        escalation: EscalationPolicy::Never, allow_read_tools: false, include_workspace_sidecar: false,
        invocation_key: None, cache_policy: CachePolicy::Bypass,
    };
    verified
        && engine
            .evaluate_with_deterministic(request, runtime.session, cancellation, |_| {
                Some(BTreeMap::from([(
                    "supported".into(),
                    ValidatedAnswer {
                        value: TypedAnswer::Boolean(verified),
                        confidence: Confidence::deterministic(),
                    },
                )]))
            })
            .await
            .is_ok_and(|outcome| {
                outcome.path == ExecutionPath::Deterministic
                    && !outcome.abstained
                    && outcome
                        .answers
                        .get("supported")
                        .is_some_and(|answer| answer.value == TypedAnswer::Boolean(true))
            })
}
