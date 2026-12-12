use super::engine::{
    CachePolicy, ChoiceOption, DecisionEngine, DecisionRequest, EscalationPolicy, ExecutionPath,
    TypedAnswer, TypedQuestion, in_decision_call,
};
use crate::tools::code_mode::Cancellation;
use std::collections::BTreeSet;
use ycoding_schema::{JsonValue, ObjectEncoder, model, session};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventAction {
    Wake,
    Defer,
    Ignore,
    Prioritize,
}

#[derive(Clone, Debug)]
pub struct EventTriageInput {
    pub archived: bool,
    pub deferred: bool,
    pub active_drain: bool,
    pub is_steer: bool,
    pub has_pending_work: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventTriageOutcome {
    pub action: EventAction,
    pub path: ExecutionPath,
    pub reason: &'static str,
}

pub fn triage_event(input: &EventTriageInput) -> EventTriageOutcome {
    if input.archived {
        return EventTriageOutcome {
            action: EventAction::Ignore,
            path: ExecutionPath::Deterministic,
            reason: "archived-session",
        };
    }
    if !input.has_pending_work {
        return EventTriageOutcome {
            action: EventAction::Ignore,
            path: ExecutionPath::Deterministic,
            reason: "no-pending-work",
        };
    }
    if input.deferred {
        return EventTriageOutcome {
            action: EventAction::Defer,
            path: ExecutionPath::Deterministic,
            reason: "session-deferred",
        };
    }
    if input.active_drain {
        return if input.is_steer {
            EventTriageOutcome {
                action: EventAction::Prioritize,
                path: ExecutionPath::Deterministic,
                reason: "active-drain-steer",
            }
        } else {
            EventTriageOutcome {
                action: EventAction::Defer,
                path: ExecutionPath::Deterministic,
                reason: "active-drain-queue",
            }
        };
    }
    EventTriageOutcome {
        action: EventAction::Wake,
        path: ExecutionPath::Deterministic,
        reason: "ready-to-wake",
    }
}

#[derive(Clone, Debug)]
pub struct HarnessCandidate {
    pub id: String,
    pub kind: String,
    pub summary: String,
    pub estimated_tokens: usize,
    pub mandatory: bool,
    pub grants_authority: bool,
}

#[derive(Clone, Debug)]
pub struct HarnessSelectionInput {
    pub task: String,
    pub candidates: Vec<HarnessCandidate>,
    pub token_budget: usize,
    pub max_items: usize,
    pub invocation_key: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HarnessSelectionOutcome {
    pub selected_ids: Vec<String>,
    pub path: ExecutionPath,
    pub used_tokens: usize,
    pub abstained: bool,
    pub escalated: bool,
}

pub async fn select_harness_resources(
    engine: &DecisionEngine,
    session_id: &session::Id,
    input: HarnessSelectionInput,
    cancellation: &Cancellation,
) -> HarnessSelectionOutcome {
    let mut selected_ids = Vec::new();
    let mut seen = BTreeSet::new();
    let mut used_tokens = 0usize;
    let mut optional = Vec::new();

    for candidate in input.candidates {
        if candidate.grants_authority || !seen.insert(candidate.id.clone()) {
            continue;
        }
        if candidate.mandatory {
            if selected_ids.len() < input.max_items
                && used_tokens.saturating_add(candidate.estimated_tokens) <= input.token_budget
            {
                used_tokens = used_tokens.saturating_add(candidate.estimated_tokens);
                selected_ids.push(candidate.id);
            }
        } else {
            optional.push(candidate);
        }
    }

    let remaining_slots = input.max_items.saturating_sub(selected_ids.len());
    let remaining_budget = input.token_budget.saturating_sub(used_tokens);
    if optional.is_empty() || remaining_slots == 0 || remaining_budget == 0 {
        return HarnessSelectionOutcome {
            selected_ids,
            path: ExecutionPath::Deterministic,
            used_tokens,
            abstained: false,
            escalated: false,
        };
    }

    let total_optional_tokens = optional.iter().fold(0usize, |acc, item| {
        acc.saturating_add(item.estimated_tokens)
    });
    if optional.len() <= remaining_slots && total_optional_tokens <= remaining_budget {
        for item in optional {
            used_tokens = used_tokens.saturating_add(item.estimated_tokens);
            selected_ids.push(item.id);
        }
        return HarnessSelectionOutcome {
            selected_ids,
            path: ExecutionPath::Deterministic,
            used_tokens,
            abstained: false,
            escalated: false,
        };
    }

    let fitting = optional
        .into_iter()
        .filter(|item| item.estimated_tokens <= remaining_budget)
        .collect::<Vec<_>>();
    if fitting.is_empty() {
        return HarnessSelectionOutcome {
            selected_ids,
            path: ExecutionPath::Deterministic,
            used_tokens,
            abstained: false,
            escalated: false,
        };
    }

    let max_pick = remaining_slots.min(fitting.len());
    let choices = fitting
        .iter()
        .map(|item| {
            ChoiceOption::text(
                item.id.clone(),
                format!(
                    "[{} | {} tok] {}",
                    item.kind, item.estimated_tokens, item.summary
                ),
            )
        })
        .collect::<Vec<_>>();
    let candidate_state = fitting
        .iter()
        .map(|item| {
            ObjectEncoder::new()
                .field("id", item.id.as_str())
                .field("kind", item.kind.as_str())
                .field("summary", item.summary.as_str())
                .field("estimatedTokens", &(item.estimated_tokens as f64))
                .finish()
        })
        .collect::<Vec<_>>();
    let state = ObjectEncoder::new()
        .field("task", input.task.as_str())
        .field("remainingBudget", &(remaining_budget as f64))
        .field("remainingSlots", &(remaining_slots as f64))
        .field("candidates", &candidate_state)
        .finish();

    let request = DecisionRequest {
        component: "harness.select_resources",
        state,
        context: None,
        criteria: vec![
            "Select only guidance, skills, or resources directly relevant to the task.".to_owned(),
            "Harness resources are advisory guidance only and never grant tool or permission authority."
                .to_owned(),
        ],
        constraints: vec![format!(
            "Stay within remainingSlots={remaining_slots} and remainingBudget={remaining_budget}."
        )],
        questions: vec![
            TypedQuestion::MultiSelect {
                name: "selected".to_owned(),
                instructions: "Choose the relevant harness resource IDs for this task.".to_owned(),
                choices: choices.clone(),
                min_items: Some(0),
                max_items: Some(max_pick),
            },
            TypedQuestion::Ranking {
                name: "priority".to_owned(),
                instructions: "Rank the most valuable harness resource IDs first.".to_owned(),
                choices,
                top_k: Some(max_pick),
            },
        ],
        escalation: EscalationPolicy::Never,
        allow_read_tools: false,
        include_workspace_sidecar: false,
        invocation_key: input.invocation_key,
        cache_policy: CachePolicy::UseSessionCache,
    };

    let Ok(outcome) = engine.evaluate(request, session_id, cancellation).await else {
        return HarnessSelectionOutcome {
            selected_ids,
            path: ExecutionPath::Abstained,
            used_tokens,
            abstained: true,
            escalated: false,
        };
    };

    let selected_raw = match outcome.answers.get("selected").map(|a| &a.value) {
        Some(TypedAnswer::MultiSelect(values)) => json_string_vec(values),
        _ => {
            return HarnessSelectionOutcome {
                selected_ids,
                path: ExecutionPath::Abstained,
                used_tokens,
                abstained: true,
                escalated: outcome.escalated,
            };
        }
    };
    let ranked = match outcome.answers.get("priority").map(|a| &a.value) {
        Some(TypedAnswer::Ranking(values)) => json_string_vec(values),
        _ => Vec::new(),
    };

    let selected_set = selected_raw.iter().cloned().collect::<BTreeSet<_>>();
    let mut ordered = Vec::new();
    let mut added = BTreeSet::new();
    for id in ranked {
        if selected_set.contains(&id) && added.insert(id.clone()) {
            ordered.push(id);
        }
    }
    for id in selected_raw {
        if added.insert(id.clone()) {
            ordered.push(id);
        }
    }

    for id in ordered {
        if selected_ids.len() >= input.max_items {
            break;
        }
        if let Some(candidate) = fitting.iter().find(|item| item.id == id)
            && used_tokens.saturating_add(candidate.estimated_tokens) <= input.token_budget
        {
            used_tokens = used_tokens.saturating_add(candidate.estimated_tokens);
            selected_ids.push(candidate.id.clone());
        }
    }

    HarnessSelectionOutcome {
        selected_ids,
        path: outcome.path,
        used_tokens,
        abstained: outcome.abstained,
        escalated: outcome.escalated,
    }
}

#[derive(Clone, Debug)]
pub struct RecallCandidate {
    pub id: String,
    pub title: String,
    pub excerpt: String,
    pub rrf_score: f64,
    pub estimated_tokens: usize,
}

#[derive(Clone, Debug)]
pub struct RecallAssessmentInput {
    pub query: String,
    pub memory_allowed: bool,
    pub memory_read_allowed: bool,
    pub candidates: Vec<RecallCandidate>,
    pub token_budget: usize,
    pub clear_accept_threshold: f64,
    pub clear_reject_threshold: f64,
    pub invocation_key: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecallAssessmentOutcome {
    pub selected_ids: Vec<String>,
    pub path: ExecutionPath,
    pub used_tokens: usize,
    pub abstained: bool,
}

pub async fn assess_recall_candidates(
    engine: &DecisionEngine,
    session_id: &session::Id,
    input: RecallAssessmentInput,
    cancellation: &Cancellation,
) -> RecallAssessmentOutcome {
    if !input.memory_allowed || !input.memory_read_allowed {
        return RecallAssessmentOutcome {
            selected_ids: Vec::new(),
            path: ExecutionPath::Deterministic,
            used_tokens: 0,
            abstained: false,
        };
    }

    let effective_budget = input
        .token_budget
        .min(crate::session::recall::AUTOMATIC_TOKEN_LIMIT);
    let mut seen = BTreeSet::new();
    let mut clear_accept = Vec::new();
    let mut borderline = Vec::new();

    for candidate in input.candidates {
        if !seen.insert(candidate.id.clone()) || !candidate.rrf_score.is_finite() {
            continue;
        }
        if candidate.rrf_score >= input.clear_accept_threshold {
            clear_accept.push(candidate);
        } else if candidate.rrf_score > input.clear_reject_threshold {
            borderline.push(candidate);
        }
    }

    clear_accept.sort_by(|a, b| b.rrf_score.total_cmp(&a.rrf_score));
    borderline.sort_by(|a, b| b.rrf_score.total_cmp(&a.rrf_score));

    let mut selected_ids = Vec::new();
    let mut used_tokens = 0usize;
    for candidate in clear_accept {
        if used_tokens.saturating_add(candidate.estimated_tokens) <= effective_budget {
            used_tokens = used_tokens.saturating_add(candidate.estimated_tokens);
            selected_ids.push(candidate.id);
        }
    }

    let remaining_budget = effective_budget.saturating_sub(used_tokens);
    let fitting_borderline = borderline
        .into_iter()
        .filter(|item| item.estimated_tokens <= remaining_budget)
        .collect::<Vec<_>>();
    if fitting_borderline.is_empty() {
        return RecallAssessmentOutcome {
            selected_ids,
            path: ExecutionPath::Deterministic,
            used_tokens,
            abstained: false,
        };
    }

    let choices = fitting_borderline
        .iter()
        .map(|item| {
            ChoiceOption::text(
                item.id.clone(),
                format!(
                    "{} (rrf={:.3}, {} tok): {}",
                    item.title, item.rrf_score, item.estimated_tokens, item.excerpt
                ),
            )
        })
        .collect::<Vec<_>>();
    let candidate_state = fitting_borderline
        .iter()
        .map(|item| {
            ObjectEncoder::new()
                .field("id", item.id.as_str())
                .field("title", item.title.as_str())
                .field("excerpt", item.excerpt.as_str())
                .field("rrfScore", &item.rrf_score)
                .field("estimatedTokens", &(item.estimated_tokens as f64))
                .finish()
        })
        .collect::<Vec<_>>();
    let state = ObjectEncoder::new()
        .field("query", input.query.as_str())
        .field("remainingBudget", &(remaining_budget as f64))
        .field("borderlineCandidates", &candidate_state)
        .finish();

    let request = DecisionRequest {
        component: "recall.assess_candidates",
        state,
        context: None,
        criteria: vec![
            "Include only borderline memory records directly useful to the query.".to_owned(),
            "Exclude stale, tangential, or redundant excerpts to preserve token budget.".to_owned(),
        ],
        constraints: vec![format!(
            "Do not exceed remainingBudget={remaining_budget} (automatic limit={}).",
            crate::session::recall::AUTOMATIC_TOKEN_LIMIT
        )],
        questions: vec![TypedQuestion::MultiSelect {
            name: "recall".to_owned(),
            instructions: "Select borderline recall candidate IDs worth injecting.".to_owned(),
            choices,
            min_items: Some(0),
            max_items: Some(fitting_borderline.len()),
        }],
        escalation: EscalationPolicy::Never,
        allow_read_tools: false,
        include_workspace_sidecar: false,
        invocation_key: input.invocation_key,
        cache_policy: CachePolicy::UseSessionCache,
    };

    let Ok(outcome) = engine.evaluate(request, session_id, cancellation).await else {
        return RecallAssessmentOutcome {
            selected_ids,
            path: ExecutionPath::Abstained,
            used_tokens,
            abstained: true,
        };
    };

    let picked = match outcome.answers.get("recall").map(|a| &a.value) {
        Some(TypedAnswer::MultiSelect(values)) => json_string_vec(values),
        _ => {
            return RecallAssessmentOutcome {
                selected_ids,
                path: ExecutionPath::Abstained,
                used_tokens,
                abstained: true,
            };
        }
    };

    let mut chosen = BTreeSet::new();
    for id in picked {
        if !chosen.insert(id.clone()) {
            continue;
        }
        if let Some(candidate) = fitting_borderline.iter().find(|item| item.id == id)
            && used_tokens.saturating_add(candidate.estimated_tokens) <= effective_budget
        {
            used_tokens = used_tokens.saturating_add(candidate.estimated_tokens);
            selected_ids.push(candidate.id.clone());
        }
    }

    RecallAssessmentOutcome {
        selected_ids,
        path: outcome.path,
        used_tokens,
        abstained: outcome.abstained,
    }
}

#[derive(Clone, Debug)]
pub struct RetentionCandidate {
    pub message_id: String,
    pub role: String,
    pub summary: String,
    pub estimated_tokens: usize,
    pub mandatory: bool,
    pub pinned: bool,
    pub protected: bool,
}

#[derive(Clone, Debug)]
pub struct RetentionAssessmentInput {
    pub task: String,
    pub candidates: Vec<RetentionCandidate>,
    pub token_budget: usize,
    pub invocation_key: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetentionAssessmentOutcome {
    pub retain_ids: Vec<String>,
    pub drop_ids: Vec<String>,
    pub path: ExecutionPath,
    pub abstained: bool,
}

pub async fn assess_retention_candidates(
    engine: &DecisionEngine,
    session_id: &session::Id,
    input: RetentionAssessmentInput,
    cancellation: &Cancellation,
) -> RetentionAssessmentOutcome {
    let mut seen = BTreeSet::new();
    let mut retain_ids = Vec::new();
    let mut protected_tokens = 0usize;
    let mut optional = Vec::new();

    for candidate in input.candidates {
        if !seen.insert(candidate.message_id.clone()) {
            continue;
        }
        if candidate.mandatory || candidate.pinned || candidate.protected {
            protected_tokens = protected_tokens.saturating_add(candidate.estimated_tokens);
            retain_ids.push(candidate.message_id);
        } else {
            optional.push(candidate);
        }
    }

    let remaining_budget = input.token_budget.saturating_sub(protected_tokens);
    if optional.is_empty() {
        return RetentionAssessmentOutcome {
            retain_ids,
            drop_ids: Vec::new(),
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }

    let total_optional_tokens = optional.iter().fold(0usize, |acc, item| {
        acc.saturating_add(item.estimated_tokens)
    });
    if total_optional_tokens <= remaining_budget {
        retain_ids.extend(optional.into_iter().map(|item| item.message_id));
        return RetentionAssessmentOutcome {
            retain_ids,
            drop_ids: Vec::new(),
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }

    if remaining_budget == 0 {
        let drop_ids = optional.into_iter().map(|item| item.message_id).collect();
        return RetentionAssessmentOutcome {
            retain_ids,
            drop_ids,
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }

    let fitting = optional
        .iter()
        .filter(|item| item.estimated_tokens <= remaining_budget)
        .cloned()
        .collect::<Vec<_>>();
    if fitting.is_empty() {
        let drop_ids = optional.into_iter().map(|item| item.message_id).collect();
        return RetentionAssessmentOutcome {
            retain_ids,
            drop_ids,
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }

    let choices = fitting
        .iter()
        .map(|item| {
            ChoiceOption::text(
                item.message_id.clone(),
                format!(
                    "[{} | {} tok] {}",
                    item.role, item.estimated_tokens, item.summary
                ),
            )
        })
        .collect::<Vec<_>>();
    let candidate_state = fitting
        .iter()
        .map(|item| {
            ObjectEncoder::new()
                .field("messageID", item.message_id.as_str())
                .field("role", item.role.as_str())
                .field("summary", item.summary.as_str())
                .field("estimatedTokens", &(item.estimated_tokens as f64))
                .finish()
        })
        .collect::<Vec<_>>();
    let state = ObjectEncoder::new()
        .field("task", input.task.as_str())
        .field("remainingBudget", &(remaining_budget as f64))
        .field("optionalMessages", &candidate_state)
        .finish();

    let request = DecisionRequest {
        component: "compaction.assess_retention",
        state,
        context: None,
        criteria: vec![
            "Retain optional messages needed for active task continuity, constraints, or recent tool outputs."
                .to_owned(),
            "Drop redundant or superseded history when over budget.".to_owned(),
        ],
        constraints: vec![format!(
            "Total retained optional tokens must not exceed remainingBudget={remaining_budget}."
        )],
        questions: vec![
            TypedQuestion::MultiSelect {
                name: "retain".to_owned(),
                instructions: "Choose optional message IDs to retain during selective compaction."
                    .to_owned(),
                choices: choices.clone(),
                min_items: Some(0),
                max_items: Some(fitting.len()),
            },
            TypedQuestion::Ranking {
                name: "priority".to_owned(),
                instructions: "Rank optional message IDs from highest to lowest retention value."
                    .to_owned(),
                choices,
                top_k: None,
            },
        ],
        escalation: EscalationPolicy::Never,
        allow_read_tools: false,
        include_workspace_sidecar: false,
        invocation_key: input.invocation_key,
        cache_policy: CachePolicy::UseSessionCache,
    };

    let fallback_tail = |retain: &mut Vec<String>| {
        let mut budget = remaining_budget;
        let mut kept = BTreeSet::new();
        for item in optional.iter().rev() {
            if item.estimated_tokens <= budget {
                budget = budget.saturating_sub(item.estimated_tokens);
                kept.insert(item.message_id.clone());
            }
        }
        let mut dropped = Vec::new();
        for item in &optional {
            if kept.contains(&item.message_id) {
                retain.push(item.message_id.clone());
            } else {
                dropped.push(item.message_id.clone());
            }
        }
        dropped
    };

    let Ok(outcome) = engine.evaluate(request, session_id, cancellation).await else {
        let drop_ids = fallback_tail(&mut retain_ids);
        return RetentionAssessmentOutcome {
            retain_ids,
            drop_ids,
            path: ExecutionPath::Abstained,
            abstained: true,
        };
    };

    let selected_raw = match outcome.answers.get("retain").map(|a| &a.value) {
        Some(TypedAnswer::MultiSelect(values)) => json_string_vec(values),
        _ => {
            let drop_ids = fallback_tail(&mut retain_ids);
            return RetentionAssessmentOutcome {
                retain_ids,
                drop_ids,
                path: ExecutionPath::Abstained,
                abstained: true,
            };
        }
    };
    let ranked = match outcome.answers.get("priority").map(|a| &a.value) {
        Some(TypedAnswer::Ranking(values)) => json_string_vec(values),
        _ => Vec::new(),
    };

    let selected_set = selected_raw.iter().cloned().collect::<BTreeSet<_>>();
    let mut ordered = Vec::new();
    let mut added = BTreeSet::new();
    for id in ranked {
        if selected_set.contains(&id) && added.insert(id.clone()) {
            ordered.push(id);
        }
    }
    for id in selected_raw {
        if added.insert(id.clone()) {
            ordered.push(id);
        }
    }

    let mut kept_optional = BTreeSet::new();
    let mut budget = remaining_budget;
    for id in ordered {
        if let Some(candidate) = fitting.iter().find(|item| item.message_id == id)
            && candidate.estimated_tokens <= budget
        {
            budget = budget.saturating_sub(candidate.estimated_tokens);
            kept_optional.insert(candidate.message_id.clone());
        }
    }

    let mut drop_ids = Vec::new();
    for item in optional {
        if kept_optional.contains(&item.message_id) {
            retain_ids.push(item.message_id);
        } else {
            drop_ids.push(item.message_id);
        }
    }

    RetentionAssessmentOutcome {
        retain_ids,
        drop_ids,
        path: outcome.path,
        abstained: outcome.abstained,
    }
}

#[derive(Clone, Debug)]
pub struct EligibleModelCandidate {
    pub model: model::Ref,
    pub label: String,
    pub capabilities: Vec<String>,
    pub cost_tier: String,
}

#[derive(Clone, Debug)]
pub struct ModelRoutingInput {
    pub task: String,
    pub explicit_user_selection: Option<model::Ref>,
    pub eligible: Vec<EligibleModelCandidate>,
    pub invocation_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelRoutingOutcome {
    pub selected: Option<model::Ref>,
    pub path: ExecutionPath,
    pub abstained: bool,
}

pub async fn select_eligible_model(
    engine: &DecisionEngine,
    session_id: &session::Id,
    input: ModelRoutingInput,
    cancellation: &Cancellation,
) -> ModelRoutingOutcome {
    if let Some(explicit) = input.explicit_user_selection {
        return ModelRoutingOutcome {
            selected: Some(explicit),
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }
    if input.eligible.is_empty() {
        return ModelRoutingOutcome {
            selected: None,
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }
    if input.eligible.len() == 1 {
        return ModelRoutingOutcome {
            selected: Some(input.eligible[0].model.clone()),
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }
    if in_decision_call() {
        return ModelRoutingOutcome {
            selected: None,
            path: ExecutionPath::Abstained,
            abstained: true,
        };
    }

    let choices = input
        .eligible
        .iter()
        .enumerate()
        .map(|(index, item)| {
            ChoiceOption::text(
                format!("candidate_{index}"),
                format!(
                    "{} [tier={}, capabilities={}]",
                    item.label,
                    item.cost_tier,
                    item.capabilities.join(",")
                ),
            )
        })
        .collect::<Vec<_>>();
    let candidate_state = input
        .eligible
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let capabilities = item
                .capabilities
                .iter()
                .map(|cap| JsonValue::String(cap.as_str().into()))
                .collect::<Vec<_>>();
            ObjectEncoder::new()
                .field("key", format!("candidate_{index}").as_str())
                .field("label", item.label.as_str())
                .field("costTier", item.cost_tier.as_str())
                .field("capabilities", &capabilities)
                .finish()
        })
        .collect::<Vec<_>>();
    let state = ObjectEncoder::new()
        .field("task", input.task.as_str())
        .field("eligibleModels", &candidate_state)
        .finish();

    let request = DecisionRequest {
        component: "model.select_eligible",
        state,
        context: None,
        criteria: vec![
            "Choose the single best-suited candidate strictly from eligibleModels for the task."
                .to_owned(),
        ],
        constraints: vec![
            "Never invent or select a model outside eligibleModels.".to_owned(),
            "Abstain if evidence is insufficient to prefer one eligible candidate.".to_owned(),
        ],
        questions: vec![TypedQuestion::Choice {
            name: "model".to_owned(),
            instructions: "Select the candidate key best suited for this task.".to_owned(),
            choices,
        }],
        escalation: EscalationPolicy::Never,
        allow_read_tools: false,
        include_workspace_sidecar: false,
        invocation_key: input.invocation_key,
        cache_policy: CachePolicy::UseSessionCache,
    };

    let Ok(outcome) = engine.evaluate(request, session_id, cancellation).await else {
        return ModelRoutingOutcome {
            selected: None,
            path: ExecutionPath::Abstained,
            abstained: true,
        };
    };

    let selected = match outcome.answers.get("model").map(|a| &a.value) {
        Some(TypedAnswer::Choice(JsonValue::String(key))) => key
            .as_str()
            .and_then(|value| value.strip_prefix("candidate_"))
            .and_then(|value| value.parse::<usize>().ok())
            .and_then(|index| input.eligible.get(index))
            .map(|candidate| candidate.model.clone()),
        _ => None,
    };

    match selected {
        Some(model) => ModelRoutingOutcome {
            selected: Some(model),
            path: outcome.path,
            abstained: outcome.abstained,
        },
        None => ModelRoutingOutcome {
            selected: None,
            path: ExecutionPath::Abstained,
            abstained: true,
        },
    }
}

#[derive(Clone, Debug)]
pub struct DelegationRoleCandidate {
    pub agent_id: String,
    pub description: String,
}

#[derive(Clone, Debug)]
pub struct DelegationAssessmentInput {
    pub task: String,
    pub ceiling_denied: bool,
    pub current_depth: usize,
    pub max_depth: usize,
    pub explicit_target: Option<String>,
    pub eligible_roles: Vec<DelegationRoleCandidate>,
    pub invocation_key: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DelegationAssessmentOutcome {
    pub should_delegate: bool,
    pub selected_role: Option<String>,
    pub path: ExecutionPath,
    pub abstained: bool,
}

pub async fn assess_delegation(
    engine: &DecisionEngine,
    session_id: &session::Id,
    input: DelegationAssessmentInput,
    cancellation: &Cancellation,
) -> DelegationAssessmentOutcome {
    if input.ceiling_denied
        || input.current_depth >= input.max_depth
        || input.eligible_roles.is_empty()
    {
        return DelegationAssessmentOutcome {
            should_delegate: false,
            selected_role: None,
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }

    if let Some(target) = input.explicit_target {
        let eligible = input
            .eligible_roles
            .iter()
            .any(|role| role.agent_id == target);
        return DelegationAssessmentOutcome {
            should_delegate: eligible,
            selected_role: eligible.then_some(target),
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }

    let mut role_choices = input
        .eligible_roles
        .iter()
        .map(|role| ChoiceOption::text(role.agent_id.clone(), role.description.clone()))
        .collect::<Vec<_>>();
    role_choices.push(ChoiceOption::text(
        "__none__",
        "Handle directly without delegating to a subagent",
    ));
    let roles_state = input
        .eligible_roles
        .iter()
        .map(|role| {
            ObjectEncoder::new()
                .field("agentID", role.agent_id.as_str())
                .field("description", role.description.as_str())
                .finish()
        })
        .collect::<Vec<_>>();
    let state = ObjectEncoder::new()
        .field("task", input.task.as_str())
        .field("currentDepth", &(input.current_depth as f64))
        .field("maxDepth", &(input.max_depth as f64))
        .field("eligibleRoles", &roles_state)
        .finish();

    let request = DecisionRequest {
        component: "orchestration.assess_delegation",
        state,
        context: None,
        criteria: vec![
            "Delegate only when isolating work into a background child session materially improves execution."
                .to_owned(),
        ],
        constraints: vec![
            "Choose only an eligible role ID or __none__; child sessions inherit denies and never widen authority."
                .to_owned(),
        ],
        questions: vec![
            TypedQuestion::Boolean {
                name: "delegate".to_owned(),
                instructions: "Should this task be delegated to a background subagent?".to_owned(),
            },
            TypedQuestion::Choice {
                name: "role".to_owned(),
                instructions: "Choose the single best eligible subagent role, or __none__."
                    .to_owned(),
                choices: role_choices,
            },
        ],
        escalation: EscalationPolicy::Never,
        allow_read_tools: false,
        include_workspace_sidecar: false,
        invocation_key: input.invocation_key,
        cache_policy: CachePolicy::UseSessionCache,
    };

    let Ok(outcome) = engine.evaluate(request, session_id, cancellation).await else {
        return DelegationAssessmentOutcome {
            should_delegate: false,
            selected_role: None,
            path: ExecutionPath::Abstained,
            abstained: true,
        };
    };

    let should_delegate = match outcome.answers.get("delegate").map(|a| &a.value) {
        Some(TypedAnswer::Boolean(flag)) => *flag,
        _ => {
            return DelegationAssessmentOutcome {
                should_delegate: false,
                selected_role: None,
                path: ExecutionPath::Abstained,
                abstained: true,
            };
        }
    };

    if !should_delegate {
        return DelegationAssessmentOutcome {
            should_delegate: false,
            selected_role: None,
            path: outcome.path,
            abstained: outcome.abstained,
        };
    }

    let role = match outcome.answers.get("role").map(|a| &a.value) {
        Some(TypedAnswer::Choice(JsonValue::String(choice))) => choice
            .to_utf8()
            .ok()
            .filter(|id| id != "__none__")
            .filter(|id| input.eligible_roles.iter().any(|r| r.agent_id == *id)),
        _ => None,
    };

    match role {
        Some(role) => DelegationAssessmentOutcome {
            should_delegate: true,
            selected_role: Some(role),
            path: outcome.path,
            abstained: outcome.abstained,
        },
        None => DelegationAssessmentOutcome {
            should_delegate: false,
            selected_role: None,
            path: ExecutionPath::Abstained,
            abstained: true,
        },
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GoalAction {
    Continue,
    Complete,
    Investigate,
    Escalate,
}

#[derive(Clone, Debug)]
pub struct GoalActionInput {
    pub objective: String,
    pub summary: String,
    pub open_review_items: usize,
    pub active_children: usize,
    pub active_shells: usize,
    pub open_rework_units: usize,
    pub verification_passed: bool,
    pub budget_exhausted: bool,
    pub invocation_key: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalActionOutcome {
    pub action: GoalAction,
    pub path: ExecutionPath,
    pub abstained: bool,
    pub escalated: bool,
}

pub async fn assess_goal_action(
    engine: &DecisionEngine,
    session_id: &session::Id,
    input: GoalActionInput,
    cancellation: &Cancellation,
) -> GoalActionOutcome {
    if input.budget_exhausted || input.open_review_items > 0 {
        return GoalActionOutcome {
            action: GoalAction::Escalate,
            path: ExecutionPath::Deterministic,
            abstained: false,
            escalated: false,
        };
    }
    if input.active_children > 0 || input.active_shells > 0 {
        return GoalActionOutcome {
            action: GoalAction::Continue,
            path: ExecutionPath::Deterministic,
            abstained: false,
            escalated: false,
        };
    }
    if input.open_rework_units > 0 || !input.verification_passed {
        return GoalActionOutcome {
            action: GoalAction::Investigate,
            path: ExecutionPath::Deterministic,
            abstained: false,
            escalated: false,
        };
    }

    let state = ObjectEncoder::new()
        .field("objective", input.objective.as_str())
        .field("summary", input.summary.as_str())
        .field("verificationPassed", &input.verification_passed)
        .finish();
    let request = DecisionRequest {
        component: "goal.assess_action",
        state,
        context: None,
        criteria: vec![
            "Select complete only when the objective and all verified outcomes are clearly satisfied."
                .to_owned(),
            "Select continue or investigate if remaining objective items still need work, or escalate when human direction is needed."
                .to_owned(),
        ],
        constraints: vec![
            "A goal advisory decision never grants permissions or overrides verification requirements."
                .to_owned(),
        ],
        questions: vec![TypedQuestion::Choice {
            name: "action".to_owned(),
            instructions: "Choose the next goal action: continue, complete, investigate, or escalate."
                .to_owned(),
            choices: vec![
                ChoiceOption::text("continue", "Continue executing remaining goal work"),
                ChoiceOption::text("complete", "Mark the goal complete"),
                ChoiceOption::text("investigate", "Investigate potential gaps before finishing"),
                ChoiceOption::text("escalate", "Pause and escalate to the user"),
            ],
        }],
        escalation: EscalationPolicy::OnUncertainty,
        allow_read_tools: false,
        include_workspace_sidecar: false,
        invocation_key: input.invocation_key,
        cache_policy: CachePolicy::UseSessionCache,
    };

    let Ok(outcome) = engine.evaluate(request, session_id, cancellation).await else {
        return GoalActionOutcome {
            action: GoalAction::Escalate,
            path: ExecutionPath::Abstained,
            abstained: true,
            escalated: false,
        };
    };

    let action = match outcome.answers.get("action").map(|a| &a.value) {
        Some(TypedAnswer::Choice(JsonValue::String(choice))) => match choice.as_str() {
            Some("continue") => Some(GoalAction::Continue),
            Some("complete") if input.verification_passed => Some(GoalAction::Complete),
            Some("investigate") => Some(GoalAction::Investigate),
            Some("escalate") => Some(GoalAction::Escalate),
            _ => None,
        },
        _ => None,
    };

    match action {
        Some(action) => GoalActionOutcome {
            action,
            path: outcome.path,
            abstained: outcome.abstained,
            escalated: outcome.escalated,
        },
        None => GoalActionOutcome {
            action: GoalAction::Escalate,
            path: ExecutionPath::Abstained,
            abstained: true,
            escalated: outcome.escalated,
        },
    }
}

#[derive(Clone, Debug)]
pub struct ToolCandidate {
    pub name: String,
    pub description: String,
    pub pinned: bool,
    pub permitted: bool,
}

#[derive(Clone, Debug)]
pub struct ToolSelectionInput {
    pub task: String,
    pub candidates: Vec<ToolCandidate>,
    pub max_tools: usize,
    pub small_set_threshold: usize,
    pub invocation_key: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolSelectionOutcome {
    pub selected_tools: Vec<String>,
    pub path: ExecutionPath,
    pub abstained: bool,
}

pub async fn select_relevant_tools(
    engine: &DecisionEngine,
    session_id: &session::Id,
    input: ToolSelectionInput,
    cancellation: &Cancellation,
) -> ToolSelectionOutcome {
    let mut seen = BTreeSet::new();
    let mut pinned = Vec::new();
    let mut optional = Vec::new();

    for candidate in input.candidates {
        if !candidate.permitted || !seen.insert(candidate.name.clone()) {
            continue;
        }
        if candidate.pinned {
            pinned.push(candidate);
        } else {
            optional.push(candidate);
        }
    }

    let total_permitted = pinned.len() + optional.len();
    if total_permitted <= input.small_set_threshold && total_permitted <= input.max_tools {
        let mut selected_tools = pinned.into_iter().map(|item| item.name).collect::<Vec<_>>();
        selected_tools.extend(optional.into_iter().map(|item| item.name));
        return ToolSelectionOutcome {
            selected_tools,
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }

    let mut selected_tools = pinned
        .into_iter()
        .take(input.max_tools)
        .map(|item| item.name)
        .collect::<Vec<_>>();
    let remaining_slots = input.max_tools.saturating_sub(selected_tools.len());
    if optional.is_empty() || remaining_slots == 0 {
        return ToolSelectionOutcome {
            selected_tools,
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }
    if optional.len() <= remaining_slots {
        selected_tools.extend(optional.into_iter().map(|item| item.name));
        return ToolSelectionOutcome {
            selected_tools,
            path: ExecutionPath::Deterministic,
            abstained: false,
        };
    }

    let choices = optional
        .iter()
        .map(|item| ChoiceOption::text(item.name.clone(), item.description.clone()))
        .collect::<Vec<_>>();
    let tools_state = optional
        .iter()
        .map(|item| {
            ObjectEncoder::new()
                .field("name", item.name.as_str())
                .field("description", item.description.as_str())
                .finish()
        })
        .collect::<Vec<_>>();
    let state = ObjectEncoder::new()
        .field("task", input.task.as_str())
        .field("remainingSlots", &(remaining_slots as f64))
        .field("permittedOptionalTools", &tools_state)
        .finish();

    let request = DecisionRequest {
        component: "tools.select_relevant",
        state,
        context: None,
        criteria: vec![
            "Select only already-permitted tools directly relevant to the task.".to_owned(),
        ],
        constraints: vec![format!(
            "Choose at most {remaining_slots} tools strictly from permittedOptionalTools; never request denied tools."
        )],
        questions: vec![TypedQuestion::MultiSelect {
            name: "tools".to_owned(),
            instructions: "Select the most relevant permitted tool names for this task.".to_owned(),
            choices,
            min_items: Some(0),
            max_items: Some(remaining_slots),
        }],
        escalation: EscalationPolicy::Never,
        allow_read_tools: false,
        include_workspace_sidecar: false,
        invocation_key: input.invocation_key,
        cache_policy: CachePolicy::UseSessionCache,
    };

    let Ok(outcome) = engine.evaluate(request, session_id, cancellation).await else {
        selected_tools.extend(
            optional
                .into_iter()
                .take(remaining_slots)
                .map(|item| item.name),
        );
        return ToolSelectionOutcome {
            selected_tools,
            path: ExecutionPath::Abstained,
            abstained: true,
        };
    };

    let picked = match outcome.answers.get("tools").map(|a| &a.value) {
        Some(TypedAnswer::MultiSelect(values)) => json_string_vec(values),
        _ => {
            selected_tools.extend(
                optional
                    .into_iter()
                    .take(remaining_slots)
                    .map(|item| item.name),
            );
            return ToolSelectionOutcome {
                selected_tools,
                path: ExecutionPath::Abstained,
                abstained: true,
            };
        }
    };

    let mut chosen = BTreeSet::new();
    for name in picked {
        if selected_tools.len() >= input.max_tools {
            break;
        }
        if chosen.insert(name.clone()) && optional.iter().any(|item| item.name == name) {
            selected_tools.push(name);
        }
    }

    ToolSelectionOutcome {
        selected_tools,
        path: outcome.path,
        abstained: outcome.abstained,
    }
}

fn json_string_vec(values: &[JsonValue]) -> Vec<String> {
    values
        .iter()
        .filter_map(|value| match value {
            JsonValue::String(text) => text.to_utf8().ok(),
            _ => None,
        })
        .collect()
}
