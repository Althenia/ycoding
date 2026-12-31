use super::{Arm, Guidance, Limits, Probe, Stop, Summary, Task, budget::DAY, digest, now, plan};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const PAIRS: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    ReusedHoldout,
    UnsupportedComposition,
    InsufficientEvidence,
    Retained,
    ScopedCanary,
    Regression,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Prior {
    pub(super) revision: String,
    pub(super) guidance: Vec<Guidance>,
    pub(super) rejected: Vec<Guidance>,
    pub(super) expires_ms: i64,
    pub(super) model_key: String,
    pub(super) tool_key: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Revision {
    id: String,
    parent: String,
    trial: String,
    task: String,
    held_out: String,
    graph: String,
    snapshot: String,
    baseline: String,
    model: String,
    tools: String,
    expires_ms: i64,
    guidance: Vec<Guidance>,
    rejected: Vec<Guidance>,
    receipts: Vec<String>,
    disposition: Disposition,
    qualified: bool,
    pairs: usize,
    canary: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Reversal {
    from: String,
    to: String,
    at_ms: i64,
    automatic: bool,
    trigger: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct History {
    current: Option<String>,
    revisions: Vec<Revision>,
    reversals: Vec<Reversal>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lineage {
    pub current: Option<String>,
    pub previous: Option<String>,
    version: u32,
    scope: &'static str,
    improvement_established: bool,
    policy: &'static str,
    canary: Option<String>,
    last_known_good: Option<String>,
    revisions: Vec<Revision>,
    reversals: Vec<Reversal>,
}

impl Lineage {
    pub fn json(&self) -> String {
        serde_json::to_string(self).expect("bounded local refinement lineage")
    }
}

fn baseline() -> String {
    digest(&format!("cargo-rebuild/v1:{}", plan::SYSTEM))
}

fn qualified(candidate: &Probe, control: &Probe) -> bool {
    plan::improves(candidate, control)
        && candidate.cost_microusd <= control.cost_microusd
        && candidate
            .tokens
            .zip(control.tokens)
            .is_some_and(|(new, old)| old > 0 && new.saturating_mul(100) <= old.saturating_mul(95))
}

impl History {
    fn get(&self, id: &str) -> Option<&Revision> {
        self.revisions.iter().find(|revision| revision.id == id)
    }

    fn tip(&self) -> Option<&Revision> {
        self.get(self.current.as_deref()?)
    }

    fn previous(&self) -> Option<String> {
        let parent = &self.tip()?.parent;
        (parent == &baseline() || self.get(parent).is_some()).then(|| parent.clone())
    }

    pub(super) fn view(&self) -> Lineage {
        Lineage {
            current: self.current.clone(),
            previous: self.previous(),
            version: 1,
            scope: "workspace_rebuild_trials_only",
            improvement_established: false,
            policy: "Explicit trials only: no automatic promotion or canary. Held-out results can inform later proposals but never replace the incumbent.",
            canary: None,
            last_known_good: None,
            revisions: self.revisions.clone(),
            reversals: self.reversals.clone(),
        }
    }

    pub(super) fn retain(&mut self, rows: &[Summary], repository: &str) {
        self.revisions.retain(|r| {
            rows.iter().any(|row| {
                row.repository == repository
                    && row.id == r.trial
                    && row.evidence_revision.as_ref() == Some(&r.id)
            })
        });
        self.reversals.retain(|event| {
            self.revisions
                .iter()
                .any(|revision| revision.id == event.from)
        });
        if self.tip().is_none() && self.current.as_ref() != Some(&baseline()) {
            self.current = None;
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.revisions.is_empty()
    }

    pub(super) fn rollback(&mut self, expected: &str) -> Result<(), Stop> {
        if self.current.as_deref() != Some(expected) {
            return Err(Stop::Stale);
        }
        let to = self.previous().ok_or(Stop::Stale)?;
        self.reversals.push(Reversal {
            from: expected.into(),
            to: to.clone(),
            at_ms: now(),
            automatic: false,
            trigger: None,
        });
        self.current = Some(to);
        Ok(())
    }

    pub(super) fn prior(&self, task: &Task, limits: Limits) -> Option<Prior> {
        let selected = self.tip()?;
        if selected.expires_ms <= now()
            || selected.canary.is_some()
            || matches!(
                selected.disposition,
                Disposition::ScopedCanary | Disposition::Regression
            )
            || selected.graph != task.graph
            || selected.snapshot != digest(task.revision())
            || selected.baseline != baseline()
            || self.revisions.iter().any(|revision| {
                [task.id(), task.held_out_id()]
                    .iter()
                    .any(|id| revision.task == *id || revision.held_out == *id)
            })
            || self
                .reversals
                .iter()
                .filter(|event| event.automatic)
                .filter_map(|event| self.get(&event.from))
                .any(|reverted| {
                    reverted.guidance == selected.guidance
                        && reverted.snapshot == selected.snapshot
                        && reverted.model == selected.model
                        && reverted.tools == selected.tools
                })
        {
            return None;
        }
        let max = limits.recall_limit.min(limits.max_items) as usize;
        let guidance = selected
            .guidance
            .iter()
            .copied()
            .filter(|_| selected.qualified)
            .filter(|g| g.text().len() <= limits.max_item_bytes as usize)
            .take(max)
            .collect::<Vec<_>>();
        let rejected = selected
            .rejected
            .iter()
            .copied()
            .filter(|g| g.text().len() <= limits.max_item_bytes as usize)
            .take(max - guidance.len())
            .collect::<Vec<_>>();
        if guidance.is_empty() && rejected.is_empty() {
            return None;
        }
        Some(Prior {
            revision: selected.id.clone(),
            guidance,
            rejected,
            expires_ms: selected.expires_ms,
            model_key: selected.model.clone(),
            tool_key: selected.tools.clone(),
        })
    }

    pub(super) fn record(&mut self, row: &mut Summary) -> Result<(), Stop> {
        if row.canary_revision.is_some() {
            return Err(Stop::Stale);
        }
        if !row.held_out_fresh {
            row.decision = Some(Disposition::ReusedHoldout);
            return Ok(());
        }
        let mut receipts = BTreeSet::new();
        if row.owner_key.is_none()
            || row.stop.is_some()
            || row.finished_ms.is_none()
            || row.recovered
            || row.cancellation_requested
            || row.in_flight != 0
            || row.attempts as usize != row.probes.len()
            || row.model_key.is_empty()
            || row.tool_key.is_empty()
            || row.task_id == row.held_out_id
            || row.tokens.is_none()
            || row.cost_microusd.is_none()
            || row.probes.iter().any(|probe| {
                probe.stop.is_some()
                    || probe.verified.is_none()
                    || probe.attempts != 1
                    || probe.tokens.is_none_or(|tokens| tokens == 0)
                    || probe.cost_microusd.is_none()
                    || !probe
                        .receipt
                        .as_ref()
                        .is_some_and(|id| !id.is_empty() && receipts.insert(id.clone()))
            })
            || self
                .revisions
                .iter()
                .any(|revision| revision.receipts.iter().any(|id| receipts.contains(id)))
        {
            return Err(Stop::MissingReceipt);
        }
        let one = |arm| {
            let mut probes = row.probes.iter().filter(|p| p.arm == arm);
            let first = probes.next().ok_or(Stop::MissingReceipt)?;
            if probes.next().is_some() {
                return Err(Stop::MissingReceipt);
            }
            Ok(first)
        };
        let primary = one(Arm::Baseline)?;
        let composed = one(Arm::Composed)?;
        let control = one(Arm::HeldOutBaseline)?;
        let candidate = one(Arm::HeldOutComposed)?;
        if !primary.guidance.is_empty()
            || !control.guidance.is_empty()
            || row.guidance != candidate.guidance
        {
            return Err(Stop::InvalidProposal);
        }
        let supported = !row.guidance.is_empty()
            && composed.guidance == row.guidance
            && plan::improves(composed, primary)
            && row.guidance.iter().all(|g| {
                row.proposals
                    .iter()
                    .any(|p| p.delta == *g && p.supported == Some(true))
            });
        let win = supported && qualified(candidate, control);
        let baseline = baseline();
        let previous = self.revisions.iter().filter(|r| {
            r.model == row.model_key
                && r.tools == row.tool_key
                && r.graph == row.graph_key
                && r.snapshot == row.snapshot
                && r.guidance == row.guidance
                && r.baseline == baseline
        });
        let pairs = if supported {
            previous.clone().count() + 1
        } else {
            0
        };
        let parent = self.current.clone().unwrap_or_else(|| baseline.clone());
        let id = digest(&format!("refinement/v1:{parent}:{}", row.json()));
        let corroborated = win
            && pairs >= PAIRS
            && previous.clone().all(|r| {
                r.qualified
                    && r.expires_ms > now()
                    && !self.reversals.iter().any(|event| event.from == r.id)
            });
        let expires_ms = row.started_ms + DAY;
        let expires_ms = if corroborated {
            previous.fold(expires_ms, |expiry, r| expiry.min(r.expires_ms))
        } else {
            expires_ms
        };
        let disposition = if !supported {
            Disposition::UnsupportedComposition
        } else if win && !corroborated {
            Disposition::InsufficientEvidence
        } else {
            Disposition::Retained
        };
        row.decision = Some(disposition);
        row.evidence_revision = Some(id.clone());
        self.revisions.push(Revision {
            id: id.clone(),
            parent,
            trial: row.id.clone(),
            task: row.task_id.clone(),
            held_out: row.held_out_id.clone(),
            graph: row.graph_key.clone(),
            snapshot: row.snapshot.clone(),
            baseline,
            model: row.model_key.clone(),
            tools: row.tool_key.clone(),
            expires_ms,
            guidance: row.guidance.clone(),
            rejected: row
                .proposals
                .iter()
                .filter(|p| p.supported == Some(false))
                .map(|p| p.delta)
                .collect(),
            receipts: receipts.into_iter().collect(),
            disposition,
            qualified: win,
            pairs,
            canary: None,
        });
        self.current = Some(id);
        Ok(())
    }
}
