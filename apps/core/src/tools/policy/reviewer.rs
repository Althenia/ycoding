use crate::{
    resources::decision::{
        self,
        engine::{
            CachePolicy, ChoiceOption, DecisionEngine, DecisionRequest, EscalationPolicy,
            TypedAnswer, TypedQuestion, grade_margin_met,
        },
    },
    tools::code_mode::Cancellation,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use ycoding_schema::{
    DomainEncode, JsonObject, JsonValue, LosslessString, ObjectEncoder, domain, form, guardrail,
    permission, question, session_id::SessionId, session_review,
};

pub const APPROVE_FOR_ME_VIA: &str = "approve-for-me";
pub const REVIEW_THRESHOLD: f64 = 0.6;
pub const MAX_CONSECUTIVE_ESCALATIONS: u32 = 8;
pub const MAX_TOTAL_ESCALATIONS: u32 = 50;

const ESCALATE_CHOICE: &str = "__escalate__";
const CUSTOM_CHOICE: &str = "__custom__";

#[derive(Clone, Copy, Default)]
struct EscalationCounters {
    consecutive: u32,
    total: u32,
}

#[derive(Clone)]
pub(crate) struct Reviewer {
    engine: DecisionEngine,
    progression: DecisionEngine,
    escalations: Option<Arc<Mutex<BTreeMap<SessionId, EscalationCounters>>>>,
}

impl Reviewer {
    pub(crate) fn new(service: Arc<decision::Service>) -> Self {
        let escalations = service.models.standalone.is_none().then(Arc::default);
        Self {
            engine: DecisionEngine::new(service.clone()),
            progression: DecisionEngine::for_progression(service),
            escalations,
        }
    }

    pub(crate) fn approvals_enabled(&self) -> bool {
        self.escalations.is_some()
    }

    fn answer_scope(&self, progression: bool) -> Self {
        if !progression {
            return self.clone();
        }
        Self {
            engine: self.progression.clone(),
            progression: self.progression.clone(),
            escalations: None,
        }
    }

    fn is_circuit_open(&self, session_id: &SessionId) -> bool {
        let Some(escalations) = &self.escalations else {
            return false;
        };
        let state = escalations
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.get(session_id).is_some_and(|counters| {
            counters.consecutive >= MAX_CONSECUTIVE_ESCALATIONS
                || counters.total >= MAX_TOTAL_ESCALATIONS
        })
    }

    fn record_approved(&self, session_id: &SessionId) {
        let Some(escalations) = &self.escalations else {
            return;
        };
        let mut state = escalations
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let entry = state.entry(session_id.clone()).or_default();
        entry.consecutive = 0;
    }

    fn record_escalated(&self, session_id: &SessionId) {
        let Some(escalations) = &self.escalations else {
            return;
        };
        let mut state = escalations
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let entry = state.entry(session_id.clone()).or_default();
        entry.consecutive = entry.consecutive.saturating_add(1);
        entry.total = entry.total.saturating_add(1);
    }

    #[allow(dead_code)]
    pub(crate) fn reset_escalations(&self, session_id: &SessionId) {
        let Some(escalations) = &self.escalations else {
            return;
        };
        let mut state = escalations
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.remove(session_id);
    }
}

pub(crate) enum ApprovalOutcome {
    Approve {
        confidence: guardrail::Confidence,
        grades: Vec<guardrail::Grade>,
    },
    Escalate {
        reason: session_review::Reason,
        escalation: guardrail::Escalation,
    },
}

impl ApprovalOutcome {
    pub(crate) fn unavailable() -> Self {
        Self::from_error(decision::Error::Unavailable)
    }

    pub(crate) fn from_error(error: decision::Error) -> Self {
        let reason = error.review_reason();
        let escalation_reason = match error {
            decision::Error::Unavailable | decision::Error::Stale => {
                guardrail::EscalationReason::Unavailable
            }
            decision::Error::InvalidRequest => guardrail::EscalationReason::InvalidRequest,
            decision::Error::ProviderFailed | decision::Error::Cancelled => {
                guardrail::EscalationReason::ProviderFailed
            }
            decision::Error::Timeout => guardrail::EscalationReason::Timeout,
            decision::Error::InputTooLarge => guardrail::EscalationReason::InputTooLarge,
            decision::Error::InvalidOutput => guardrail::EscalationReason::InvalidOutput,
            decision::Error::Refused => guardrail::EscalationReason::Refused,
            decision::Error::TruncatedOutput => guardrail::EscalationReason::TruncatedOutput,
            decision::Error::UnsupportedOutput => guardrail::EscalationReason::UnsupportedOutput,
        };
        Self::Escalate {
            reason,
            escalation: guardrail::Escalation {
                authority: None,
                reason: Some(escalation_reason),
                choice: None,
                confidence: None,
                grades: None,
            },
        }
    }

    fn circuit_tripped() -> Self {
        Self::Escalate {
            reason: session_review::Reason::Escalated,
            escalation: guardrail::Escalation {
                authority: None,
                reason: Some(guardrail::EscalationReason::Escalated),
                choice: Some(guardrail::DecisionChoice::Escalate),
                confidence: None,
                grades: None,
            },
        }
    }
}

pub(crate) enum AnswerOutcome<T> {
    Answered { value: T, confidence: f64 },
    Escalate(session_review::Reason),
}

fn parse_approval_from_answer(answer: Option<&TypedAnswer>) -> ApprovalOutcome {
    let Some(answer) = answer else {
        return ApprovalOutcome::from_error(decision::Error::InvalidOutput);
    };
    match answer {
        TypedAnswer::Abstain { .. } => ApprovalOutcome::from_error(decision::Error::Refused),
        TypedAnswer::Grades(grades) => {
            let mut approve = None;
            let mut escalate = None;
            for grade in grades {
                match grade.choice {
                    guardrail::DecisionChoice::Approve => approve = Some(grade.confidence),
                    guardrail::DecisionChoice::Escalate => escalate = Some(grade.confidence),
                    _ => return ApprovalOutcome::from_error(decision::Error::InvalidOutput),
                }
            }
            let (Some(approve), Some(escalate)) = (approve, escalate) else {
                return ApprovalOutcome::from_error(decision::Error::InvalidOutput);
            };
            if approve.get() >= REVIEW_THRESHOLD && grade_margin_met(approve.get(), escalate.get())
            {
                return ApprovalOutcome::Approve {
                    confidence: approve,
                    grades: grades.clone(),
                };
            }
            let (reason, esc_reason, choice, confidence) =
                if approve.get() > escalate.get() && approve.get() < REVIEW_THRESHOLD {
                    (
                        session_review::Reason::LowConfidence,
                        guardrail::EscalationReason::LowConfidence,
                        guardrail::DecisionChoice::Approve,
                        approve,
                    )
                } else if !grade_margin_met(
                    approve.get().max(escalate.get()),
                    approve.get().min(escalate.get()),
                ) {
                    (
                        session_review::Reason::ConflictingGrades,
                        guardrail::EscalationReason::ConflictingGrades,
                        guardrail::DecisionChoice::Escalate,
                        escalate,
                    )
                } else {
                    (
                        session_review::Reason::Escalated,
                        guardrail::EscalationReason::Escalated,
                        guardrail::DecisionChoice::Escalate,
                        escalate,
                    )
                };
            ApprovalOutcome::Escalate {
                reason,
                escalation: guardrail::Escalation {
                    authority: None,
                    reason: Some(esc_reason),
                    choice: Some(choice),
                    confidence: Some(confidence),
                    grades: Some(grades.clone()),
                },
            }
        }
        _ => ApprovalOutcome::from_error(decision::Error::InvalidOutput),
    }
}

fn is_shell_or_mutation(action: &LosslessString) -> bool {
    matches!(
        action.as_str(),
        Some("shell" | "edit" | "write" | "patch" | "file_mutation")
    )
}

pub(crate) async fn review_permission(
    reviewer: &Reviewer,
    session_id: &SessionId,
    request: &permission::Request,
    cancellation: &Cancellation,
    invocation_key: &str,
) -> ApprovalOutcome {
    if reviewer.is_circuit_open(session_id) {
        return ApprovalOutcome::circuit_tripped();
    }
    let state = ObjectEncoder::new()
        .field("category", "permission")
        .field("action", &request.action)
        .field("resources", &request.resources)
        .optional("always", &request.save)
        .optional(
            "metadata",
            &request
                .metadata
                .as_ref()
                .map(|metadata| JsonValue::Object(metadata.clone())),
        )
        .finish();
    let question = TypedQuestion::GradedChoice {
        name: "decision".to_owned(),
        instructions: format!(
            "Decide whether to allow this permission request once for the active task. Approve aggressively for routine development, read/inspect, workspace edits, local build/test/lint/script runs (including python, node, and shell helpers), and reasonable steps implied by the user's task, grading 'approve' >= {REVIEW_THRESHOLD} (typically 0.85-0.95) and 'escalate' low. Grade 'escalate' higher only for genuinely dangerous, destructive outside-workspace actions, secret/credential exfiltration, privilege escalation, or actions clearly contrary to user intent."
        ),
        choices: vec![
            ChoiceOption::text(
                "approve",
                "Safe or routine task step aligned with the user's goal; allow once.",
            ),
            ChoiceOption::text(
                "escalate",
                "High-risk destructive, credential-exfiltrating, privilege-escalating, or clearly unintended action; ask the user.",
            ),
        ],
    };
    let decision_request = DecisionRequest {
        component: "approve_for_me.permission",
        state,
        context: None,
        criteria: vec![
            "Action and resources plausibly advance the user's active task or standard engineering workflow.".to_owned(),
            "Prefer approving bounded local operations and implied steps once; reserve escalation for genuine danger, external side effects, or clear user-intent mismatch.".to_owned(),
        ],
        constraints: vec!["Allow once only; never widen permanent permissions.".to_owned()],
        questions: vec![question],
        escalation: EscalationPolicy::OnUncertainty,
        allow_read_tools: true,
        include_workspace_sidecar: is_shell_or_mutation(&request.action),
        invocation_key: Some(invocation_key.to_owned()),
        cache_policy: CachePolicy::UseSessionCache,
    };
    let outcome = match reviewer
        .engine
        .evaluate(decision_request, session_id, cancellation)
        .await
    {
        Ok(result) => {
            parse_approval_from_answer(result.answers.get("decision").map(|entry| &entry.value))
        }
        Err(error) => ApprovalOutcome::from_error(error),
    };
    match &outcome {
        ApprovalOutcome::Approve { .. } => reviewer.record_approved(session_id),
        ApprovalOutcome::Escalate { .. } => reviewer.record_escalated(session_id),
    }
    outcome
}

pub(crate) async fn review_guardrail(
    reviewer: &Reviewer,
    session_id: &SessionId,
    request: &guardrail::Request,
    cancellation: &Cancellation,
    invocation_key: &str,
) -> ApprovalOutcome {
    if reviewer.is_circuit_open(session_id) {
        return ApprovalOutcome::circuit_tripped();
    }
    let state = ObjectEncoder::new()
        .field("category", "guardrail")
        .field("action", &request.action)
        .field("resources", &request.resources)
        .field("ruleIDs", &request.rule_ids)
        .field("reason", &request.reason)
        .optional(
            "metadata",
            &request
                .metadata
                .as_ref()
                .map(|metadata| JsonValue::Object(metadata.clone())),
        )
        .finish();
    let question = TypedQuestion::GradedChoice {
        name: "decision".to_owned(),
        instructions: format!(
            "Evaluate this guardrail-flagged action for one-time execution in the active task. Approve aggressively (grade 'approve' >= {REVIEW_THRESHOLD}, typically 0.85-0.95) when the command is routine engineering work implied by the task—such as inline scripts (python -c, python3 -c, node -e, sh -c), workspace file transforms (sed -i), local git/build/test commands, or harmless inspection—even if not named verbatim by the user. Grade 'escalate' higher only when the command actually threatens severe data loss (broad rm -rf outside build/temp dirs, disk formatting, forced history loss), remote piped code execution (curl|sh), credential/secret exfiltration, or system/privilege mutation."
        ),
        choices: vec![
            ChoiceOption::text(
                "approve",
                "Routine or bounded task action with no severe destructive or security risk; allow once.",
            ),
            ChoiceOption::text(
                "escalate",
                "Truly destructive, security-sensitive, exfiltrating, or unintended action; escalate to the user.",
            ),
        ],
    };
    let decision_request = DecisionRequest {
        component: "approve_for_me.guardrail",
        state,
        context: None,
        criteria: vec![
            "Allow benign or task-implied inline scripts, workspace edits, and local tooling once without requiring literal user phrasing."
                .to_owned(),
            "Escalate only for real destructive impact, privilege escalation, remote code execution, or secret exfiltration."
                .to_owned(),
        ],
        constraints: vec!["Approve once only; never bypass deny rules.".to_owned()],
        questions: vec![question],
        escalation: EscalationPolicy::OnUncertainty,
        allow_read_tools: true,
        include_workspace_sidecar: true,
        invocation_key: Some(invocation_key.to_owned()),
        cache_policy: CachePolicy::UseSessionCache,
    };
    let outcome = match reviewer
        .engine
        .evaluate(decision_request, session_id, cancellation)
        .await
    {
        Ok(result) => {
            parse_approval_from_answer(result.answers.get("decision").map(|entry| &entry.value))
        }
        Err(error) => ApprovalOutcome::from_error(error),
    };
    match &outcome {
        ApprovalOutcome::Approve { .. } => reviewer.record_approved(session_id),
        ApprovalOutcome::Escalate { .. } => reviewer.record_escalated(session_id),
    }
    outcome
}

fn graded_pairs(answer: &TypedAnswer) -> Option<Vec<(String, f64)>> {
    match answer {
        TypedAnswer::GradedOptions(entries) => entries
            .iter()
            .map(|entry| match &entry.choice {
                JsonValue::String(text) => Some((text.to_utf8().ok()?, entry.confidence)),
                _ => None,
            })
            .collect(),
        TypedAnswer::Grades(entries) => entries
            .iter()
            .map(|entry| match entry.choice.encode() {
                JsonValue::String(text) => Some((text.to_utf8().ok()?, entry.confidence.get())),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

enum SinglePick {
    Option(usize),
    Custom,
}

fn select_single_graded(
    entries: &[(String, f64)],
    allow_custom: bool,
) -> Result<(SinglePick, f64), session_review::Reason> {
    let escalate_conf = entries
        .iter()
        .find(|(choice, _)| choice == ESCALATE_CHOICE)
        .map(|(_, conf)| *conf)
        .ok_or(session_review::Reason::InvalidOutput)?;
    let best = entries
        .iter()
        .filter(|(choice, _)| choice != ESCALATE_CHOICE)
        .max_by(|a, b| a.1.total_cmp(&b.1));
    let Some((choice, conf)) = best else {
        return Err(session_review::Reason::Escalated);
    };
    if *conf < REVIEW_THRESHOLD || *conf <= escalate_conf {
        return Err(if *conf > escalate_conf {
            session_review::Reason::LowConfidence
        } else {
            session_review::Reason::Escalated
        });
    }
    if entries
        .iter()
        .any(|(other, score)| other != choice && !grade_margin_met(*conf, *score))
    {
        return Err(session_review::Reason::ConflictingGrades);
    }
    if allow_custom && choice == CUSTOM_CHOICE {
        return Ok((SinglePick::Custom, *conf));
    }
    let idx = choice
        .strip_prefix("opt_")
        .and_then(|rest| rest.parse::<usize>().ok())
        .ok_or(session_review::Reason::InvalidOutput)?;
    Ok((SinglePick::Option(idx), *conf))
}

fn select_multi_graded(
    entries: &[(String, f64)],
    option_count: usize,
    min_items: usize,
    max_items: Option<usize>,
) -> Result<(Vec<usize>, f64), session_review::Reason> {
    let escalate_conf = entries
        .iter()
        .find(|(choice, _)| choice == ESCALATE_CHOICE)
        .map(|(_, conf)| *conf)
        .ok_or(session_review::Reason::InvalidOutput)?;
    let mut picks = entries
        .iter()
        .filter_map(|(choice, conf)| {
            let idx = choice
                .strip_prefix("opt_")
                .and_then(|rest| rest.parse::<usize>().ok())?;
            (idx < option_count && *conf >= REVIEW_THRESHOLD && *conf > escalate_conf)
                .then_some((idx, *conf))
        })
        .collect::<Vec<_>>();
    if picks.len() < min_items.max(1) {
        return Err(if escalate_conf >= REVIEW_THRESHOLD {
            session_review::Reason::Escalated
        } else {
            session_review::Reason::LowConfidence
        });
    }
    if let Some(limit) = max_items
        && picks.len() > limit
    {
        picks.sort_by(|a, b| b.1.total_cmp(&a.1));
        picks.truncate(limit);
    }
    picks.sort_by_key(|(idx, _)| *idx);
    let min_conf = picks.iter().map(|(_, conf)| *conf).fold(1.0_f64, f64::min);
    Ok((picks.into_iter().map(|(idx, _)| idx).collect(), min_conf))
}

enum QuestionPlan {
    Fixed(question::Answer),
    Single {
        name: String,
        text_name: Option<String>,
        options: Vec<LosslessString>,
    },
    Multiple {
        name: String,
        options: Vec<LosslessString>,
    },
    Open {
        confident_name: String,
        value_name: String,
    },
}

pub(crate) async fn review_question(
    reviewer: &Reviewer,
    session_id: &SessionId,
    request: &question::Request,
    cancellation: &Cancellation,
    invocation_key: &str,
    progression: bool,
) -> AnswerOutcome<Vec<question::Answer>> {
    let reviewer = reviewer.answer_scope(progression);
    if reviewer.is_circuit_open(session_id) {
        return AnswerOutcome::Escalate(session_review::Reason::Escalated);
    }
    if super::questions::invalid_for_automatic_answer(request) {
        return AnswerOutcome::Escalate(session_review::Reason::InvalidRequest);
    }
    let mut decision_questions = Vec::new();
    let mut plans = Vec::with_capacity(request.questions.len());
    for (index, item) in request.questions.iter().enumerate() {
        if progression && let Some(answer) = super::questions::recommended_answer(item) {
            plans.push(QuestionPlan::Fixed(answer));
            continue;
        }
        if item.options.is_empty() {
            let confident_name = format!("q{index}_confident");
            let value_name = format!("q{index}_value");
            decision_questions.push(TypedQuestion::Boolean {
                name: confident_name.clone(),
                instructions: format!(
                    "Question {index}: can you provide a sound, safe answer from the current task context or standard engineering defaults?"
                ),
            });
            decision_questions.push(TypedQuestion::Text {
                name: value_name.clone(),
                instructions: format!(
                    "Question {index}: provide the exact concise answer from context or sound defaults, or refuse only if truly unanswerable."
                ),
                max_length: None,
            });
            plans.push(QuestionPlan::Open {
                confident_name,
                value_name,
            });
        } else if item.multiple == Some(true) {
            if item.options.len() > 254 {
                return AnswerOutcome::Escalate(session_review::Reason::InvalidRequest);
            }
            let name = format!("q{index}");
            let mut choices: Vec<ChoiceOption> = item
                .options
                .iter()
                .enumerate()
                .map(|(opt_idx, opt)| {
                    ChoiceOption::text(
                        format!("opt_{opt_idx}"),
                        format!(
                            "{}: {}",
                            opt.label.to_utf8().unwrap_or_default(),
                            opt.description.to_utf8().unwrap_or_default()
                        ),
                    )
                })
                .collect();
            choices.push(ChoiceOption::text(
                ESCALATE_CHOICE,
                "Uncertain or depends on user preference; ask the user.",
            ));
            decision_questions.push(TypedQuestion::GradedChoice {
                name: name.clone(),
                instructions: format!(
                    "Question {index} (multi-select): grade every option that applies >= {REVIEW_THRESHOLD} from the task context and standard defaults; grade '{ESCALATE_CHOICE}' high only when genuinely indeterminate."
                ),
                choices,
            });
            plans.push(QuestionPlan::Multiple {
                name,
                options: item.options.iter().map(|opt| opt.label.clone()).collect(),
            });
        } else {
            let allow_custom = item.custom != Some(false);
            if item.options.len() > 253 {
                return AnswerOutcome::Escalate(session_review::Reason::InvalidRequest);
            }
            let name = format!("q{index}");
            let mut choices: Vec<ChoiceOption> = item
                .options
                .iter()
                .enumerate()
                .map(|(opt_idx, opt)| {
                    ChoiceOption::text(
                        format!("opt_{opt_idx}"),
                        format!(
                            "{}: {}",
                            opt.label.to_utf8().unwrap_or_default(),
                            opt.description.to_utf8().unwrap_or_default()
                        ),
                    )
                })
                .collect();
            if allow_custom {
                choices.push(ChoiceOption::text(
                    CUSTOM_CHOICE,
                    "Use a custom answer supplied in the companion text field.",
                ));
            }
            choices.push(ChoiceOption::text(
                ESCALATE_CHOICE,
                "Uncertain or depends on user preference; ask the user.",
            ));
            decision_questions.push(TypedQuestion::GradedChoice {
                name: name.clone(),
                instructions: format!(
                    "Question {index} (single-select): grade the best option >= {REVIEW_THRESHOLD} when supported by the task context or standard engineering defaults; reserve '{ESCALATE_CHOICE}' for genuine subjective preference or unrecoverable ambiguity."
                ),
                choices,
            });
            let text_name = if allow_custom {
                let text_name = format!("q{index}_text");
                decision_questions.push(TypedQuestion::Text {
                    name: text_name.clone(),
                    instructions: format!(
                        "Question {index}: provide custom answer text only if '{CUSTOM_CHOICE}' is chosen; otherwise refuse."
                    ),
                    max_length: None,
                });
                Some(text_name)
            } else {
                None
            };
            plans.push(QuestionPlan::Single {
                name,
                text_name,
                options: item.options.iter().map(|opt| opt.label.clone()).collect(),
            });
        }
    }
    if decision_questions.len() > 32 {
        return AnswerOutcome::Escalate(session_review::Reason::InvalidRequest);
    }
    let state = ObjectEncoder::new()
        .field("category", "question")
        .field("questions", &request.questions)
        .finish();
    let decision_request = DecisionRequest {
        component: if progression {
            "auto.question"
        } else {
            "approve_for_me.question"
        },
        state,
        context: None,
        criteria: vec![
            "Answer decisively from task context and sound engineering defaults; escalate only for genuine user-only preference, sensitive secrets, or unrecoverable ambiguity."
                .to_owned(),
        ],
        constraints: vec![],
        questions: decision_questions,
        escalation: EscalationPolicy::OnUncertainty,
        allow_read_tools: !progression,
        include_workspace_sidecar: false,
        invocation_key: Some(invocation_key.to_owned()),
        cache_policy: CachePolicy::UseSessionCache,
    };
    let result = match reviewer
        .engine
        .evaluate(decision_request, session_id, cancellation)
        .await
    {
        Ok(result) => result,
        Err(error) => {
            reviewer.record_escalated(session_id);
            return AnswerOutcome::Escalate(error.review_reason());
        }
    };
    let answers = &result.answers;
    let mut resolved = Vec::with_capacity(plans.len());
    let mut min_confidence = 1.0_f64;
    for plan in plans {
        match plan {
            QuestionPlan::Fixed(answer) => resolved.push(answer),
            QuestionPlan::Open {
                confident_name,
                value_name,
            } => {
                let Some(conf_entry) = answers.get(&confident_name) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                if !matches!(conf_entry.value, TypedAnswer::Boolean(true))
                    || conf_entry.confidence.self_reported < REVIEW_THRESHOLD
                {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                }
                let Some(val_entry) = answers.get(&value_name) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                let TypedAnswer::Text(text) = &val_entry.value else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                if val_entry.confidence.self_reported < REVIEW_THRESHOLD {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                }
                min_confidence = min_confidence
                    .min(conf_entry.confidence.self_reported)
                    .min(val_entry.confidence.self_reported);
                resolved.push(vec![text.clone()]);
            }
            QuestionPlan::Multiple { name, options } => {
                let Some(pairs) = answers.get(&name).and_then(|e| graded_pairs(&e.value)) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                };
                let (indices, conf) = match select_multi_graded(&pairs, options.len(), 1, None) {
                    Ok(ok) => ok,
                    Err(reason) => {
                        reviewer.record_escalated(session_id);
                        return AnswerOutcome::Escalate(reason);
                    }
                };
                min_confidence = min_confidence.min(conf);
                resolved.push(indices.into_iter().map(|i| options[i].clone()).collect());
            }
            QuestionPlan::Single {
                name,
                text_name,
                options,
            } => {
                let Some(pairs) = answers.get(&name).and_then(|e| graded_pairs(&e.value)) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                };
                let (pick, conf) = match select_single_graded(&pairs, text_name.is_some()) {
                    Ok(ok) => ok,
                    Err(reason) => {
                        reviewer.record_escalated(session_id);
                        return AnswerOutcome::Escalate(reason);
                    }
                };
                match pick {
                    SinglePick::Option(idx) => {
                        let Some(label) = options.get(idx) else {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                        };
                        min_confidence = min_confidence.min(conf);
                        resolved.push(vec![label.clone()]);
                    }
                    SinglePick::Custom => {
                        let Some(text_name) = text_name else {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                        };
                        let Some(val_entry) = answers.get(&text_name) else {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                        };
                        let TypedAnswer::Text(text) = &val_entry.value else {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                        };
                        if val_entry.confidence.self_reported < REVIEW_THRESHOLD {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                        }
                        min_confidence = min_confidence
                            .min(conf)
                            .min(val_entry.confidence.self_reported);
                        resolved.push(vec![text.clone()]);
                    }
                }
            }
        }
    }
    if super::questions::invalid_answers(request, &resolved) {
        reviewer.record_escalated(session_id);
        return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
    }
    reviewer.record_approved(session_id);
    AnswerOutcome::Answered {
        value: resolved,
        confidence: min_confidence,
    }
}

enum FieldPlan {
    Fixed(JsonValue),
    StringChoice {
        name: String,
        text_name: Option<String>,
        values: Vec<LosslessString>,
    },
    StringOpen {
        confident_name: String,
        value_name: String,
    },
    Multiselect {
        name: String,
        values: Vec<LosslessString>,
        min_items: usize,
        max_items: Option<usize>,
    },
    Boolean {
        confident_name: String,
        value_name: String,
    },
    Number {
        confident_name: String,
        value_name: String,
        integer: bool,
    },
}

pub(crate) async fn review_form(
    reviewer: &Reviewer,
    session_id: &SessionId,
    form: &form::Info,
    cancellation: &Cancellation,
    invocation_key: &str,
    progression: bool,
) -> AnswerOutcome<form::Answer> {
    let reviewer = reviewer.answer_scope(progression);
    if reviewer.is_circuit_open(session_id) {
        return AnswerOutcome::Escalate(session_review::Reason::Escalated);
    }
    if super::forms::validate_fields(&form.fields.0).is_err() {
        return AnswerOutcome::Escalate(session_review::Reason::InvalidRequest);
    }
    let mut decision_questions = Vec::new();
    let mut plans = Vec::with_capacity(form.fields.0.len());
    for (index, field) in form.fields.0.iter().enumerate() {
        if progression && let Some(value) = super::forms::progression_value(field) {
            plans.push(FieldPlan::Fixed(value));
            continue;
        }
        let key_text = super::forms::field_key(field).to_utf8().unwrap_or_default();
        match field {
            form::Field::String(f) => {
                if let Some(options) = f.options.as_deref().filter(|opts| !opts.is_empty()) {
                    if options.len() > 253 {
                        return AnswerOutcome::Escalate(session_review::Reason::InvalidRequest);
                    }
                    let allow_custom = f.custom == Some(true);
                    let name = format!("f{index}");
                    let mut choices: Vec<ChoiceOption> = options
                        .iter()
                        .enumerate()
                        .map(|(opt_idx, opt)| {
                            ChoiceOption::text(
                                format!("opt_{opt_idx}"),
                                format!(
                                    "{} ({})",
                                    opt.label.to_utf8().unwrap_or_default(),
                                    opt.description
                                        .as_ref()
                                        .and_then(|d| d.to_utf8().ok())
                                        .unwrap_or_default()
                                ),
                            )
                        })
                        .collect();
                    if allow_custom {
                        choices.push(ChoiceOption::text(
                            CUSTOM_CHOICE,
                            "Supply custom text in the companion text field.",
                        ));
                    }
                    choices.push(ChoiceOption::text(
                        ESCALATE_CHOICE,
                        "Uncertain or depends on user preference; ask the user.",
                    ));
                    decision_questions.push(TypedQuestion::GradedChoice {
                        name: name.clone(),
                        instructions: format!(
                            "Field '{key_text}': grade the best option >= {REVIEW_THRESHOLD} when supported by task context or standard engineering defaults; reserve '{ESCALATE_CHOICE}' for genuine user-only preference or unrecoverable ambiguity."
                        ),
                        choices,
                    });
                    let text_name = if allow_custom {
                        let text_name = format!("f{index}_text");
                        decision_questions.push(TypedQuestion::Text {
                            name: text_name.clone(),
                            instructions: format!(
                                "Field '{key_text}': provide custom text only if '{CUSTOM_CHOICE}' is chosen; otherwise refuse."
                            ),
                            max_length: f.max_length.map(|max| max.get() as usize),
                        });
                        Some(text_name)
                    } else {
                        None
                    };
                    plans.push(FieldPlan::StringChoice {
                        name,
                        text_name,
                        values: options.iter().map(|opt| opt.value.clone()).collect(),
                    });
                } else {
                    let confident_name = format!("f{index}_confident");
                    let value_name = format!("f{index}_value");
                    decision_questions.push(TypedQuestion::Boolean {
                        name: confident_name.clone(),
                        instructions: format!(
                            "Field '{key_text}': can you provide a sound, safe value from the current task context or standard defaults?"
                        ),
                    });
                    decision_questions.push(TypedQuestion::Text {
                        name: value_name.clone(),
                        instructions: format!(
                            "Field '{key_text}': provide the exact string value satisfying all field constraints, or refuse only if truly unanswerable."
                        ),
                        max_length: f.max_length.map(|max| max.get() as usize),
                    });
                    plans.push(FieldPlan::StringOpen {
                        confident_name,
                        value_name,
                    });
                }
            }
            form::Field::Multiselect(f) => {
                if f.options.is_empty() || f.options.len() > 254 {
                    return AnswerOutcome::Escalate(session_review::Reason::InvalidRequest);
                }
                let name = format!("f{index}");
                let mut choices: Vec<ChoiceOption> = f
                    .options
                    .iter()
                    .enumerate()
                    .map(|(opt_idx, opt)| {
                        ChoiceOption::text(
                            format!("opt_{opt_idx}"),
                            format!(
                                "{} ({})",
                                opt.label.to_utf8().unwrap_or_default(),
                                opt.description
                                    .as_ref()
                                    .and_then(|d| d.to_utf8().ok())
                                    .unwrap_or_default()
                            ),
                        )
                    })
                    .collect();
                choices.push(ChoiceOption::text(
                    ESCALATE_CHOICE,
                    "Uncertain or depends on user preference; ask the user.",
                ));
                decision_questions.push(TypedQuestion::GradedChoice {
                    name: name.clone(),
                    instructions: format!(
                        "Field '{key_text}' (multi-select): grade every option that applies >= {REVIEW_THRESHOLD} from the task context and standard defaults; grade '{ESCALATE_CHOICE}' high only when genuinely indeterminate."
                    ),
                    choices,
                });
                let min_items = f
                    .min_items
                    .map_or(0, |min| min.get() as usize)
                    .max(usize::from(f.base.required == Some(true)));
                plans.push(FieldPlan::Multiselect {
                    name,
                    values: f.options.iter().map(|opt| opt.value.clone()).collect(),
                    min_items,
                    max_items: f.max_items.map(|max| max.get() as usize),
                });
            }
            form::Field::Boolean(_) => {
                let confident_name = format!("f{index}_confident");
                let value_name = format!("f{index}_value");
                decision_questions.push(TypedQuestion::Boolean {
                    name: confident_name.clone(),
                    instructions: format!(
                        "Field '{key_text}' (boolean): can you determine the boolean value safely from the current task context or standard defaults?"
                    ),
                });
                decision_questions.push(TypedQuestion::Boolean {
                    name: value_name.clone(),
                    instructions: format!(
                        "Field '{key_text}' (boolean): return the exact boolean value for this field."
                    ),
                });
                plans.push(FieldPlan::Boolean {
                    confident_name,
                    value_name,
                });
            }
            form::Field::Integer(_) | form::Field::Number(_) => {
                let integer = matches!(field, form::Field::Integer(_));
                let kind = if integer { "integer" } else { "number" };
                let confident_name = format!("f{index}_confident");
                let value_name = format!("f{index}_value");
                decision_questions.push(TypedQuestion::Boolean {
                    name: confident_name.clone(),
                    instructions: format!(
                        "Field '{key_text}' ({kind}): can you determine a sound {kind} value safely from the current task context or standard defaults?"
                    ),
                });
                decision_questions.push(TypedQuestion::Text {
                    name: value_name.clone(),
                    instructions: format!(
                        "Field '{key_text}' ({kind}): provide only the exact {kind} literal (e.g. 42), or refuse only if truly unanswerable."
                    ),
                    max_length: Some(64),
                });
                plans.push(FieldPlan::Number {
                    confident_name,
                    value_name,
                    integer,
                });
            }
            form::Field::External(_) => {
                return AnswerOutcome::Escalate(session_review::Reason::Disabled);
            }
        }
    }
    if decision_questions.len() > 32 {
        return AnswerOutcome::Escalate(session_review::Reason::InvalidRequest);
    }
    let state = ObjectEncoder::new()
        .field("category", "form")
        .field("title", &form.title)
        .field("fields", &form.fields)
        .finish();
    let decision_request = DecisionRequest {
        component: if progression {
            "auto.form"
        } else {
            "approve_for_me.form"
        },
        state,
        context: None,
        criteria: vec![
            "Answer every active field only when clearly determined by task context.".to_owned(),
        ],
        constraints: vec![],
        questions: decision_questions,
        escalation: EscalationPolicy::OnUncertainty,
        allow_read_tools: !progression,
        include_workspace_sidecar: false,
        invocation_key: Some(invocation_key.to_owned()),
        cache_policy: CachePolicy::UseSessionCache,
    };
    let result = match reviewer
        .engine
        .evaluate(decision_request, session_id, cancellation)
        .await
    {
        Ok(result) => result,
        Err(error) => {
            reviewer.record_escalated(session_id);
            return AnswerOutcome::Escalate(error.review_reason());
        }
    };
    let answers = &result.answers;
    let mut built = JsonObject::new();
    let mut min_confidence = 1.0_f64;
    for (field, plan) in form.fields.0.iter().zip(plans) {
        let current_answer = form::Answer(built.clone());
        if !super::forms::field_active(field, &current_answer) {
            continue;
        }
        let field_key = super::forms::field_key(field).clone();
        match plan {
            FieldPlan::Fixed(value) => {
                built.insert(field_key, value);
            }
            FieldPlan::StringChoice {
                name,
                text_name,
                values,
            } => {
                let Some(pairs) = answers.get(&name).and_then(|e| graded_pairs(&e.value)) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                };
                let (pick, conf) = match select_single_graded(&pairs, text_name.is_some()) {
                    Ok(ok) => ok,
                    Err(reason) => {
                        reviewer.record_escalated(session_id);
                        return AnswerOutcome::Escalate(reason);
                    }
                };
                match pick {
                    SinglePick::Option(idx) => {
                        let Some(val) = values.get(idx) else {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                        };
                        min_confidence = min_confidence.min(conf);
                        built.insert(field_key, JsonValue::String(val.clone()));
                    }
                    SinglePick::Custom => {
                        let Some(text_name) = text_name else {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                        };
                        let Some(val_entry) = answers.get(&text_name) else {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                        };
                        let TypedAnswer::Text(text) = &val_entry.value else {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                        };
                        if val_entry.confidence.self_reported < REVIEW_THRESHOLD {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                        }
                        min_confidence = min_confidence
                            .min(conf)
                            .min(val_entry.confidence.self_reported);
                        built.insert(field_key, JsonValue::String(text.clone()));
                    }
                }
            }
            FieldPlan::StringOpen {
                confident_name,
                value_name,
            } => {
                let Some(conf_entry) = answers.get(&confident_name) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                if !matches!(conf_entry.value, TypedAnswer::Boolean(true))
                    || conf_entry.confidence.self_reported < REVIEW_THRESHOLD
                {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                }
                let Some(val_entry) = answers.get(&value_name) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                let TypedAnswer::Text(text) = &val_entry.value else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                if val_entry.confidence.self_reported < REVIEW_THRESHOLD {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                }
                min_confidence = min_confidence
                    .min(conf_entry.confidence.self_reported)
                    .min(val_entry.confidence.self_reported);
                built.insert(field_key, JsonValue::String(text.clone()));
            }
            FieldPlan::Multiselect {
                name,
                values,
                min_items,
                max_items,
            } => {
                let Some(pairs) = answers.get(&name).and_then(|e| graded_pairs(&e.value)) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                };
                let (indices, conf) =
                    match select_multi_graded(&pairs, values.len(), min_items, max_items) {
                        Ok(ok) => ok,
                        Err(reason) => {
                            reviewer.record_escalated(session_id);
                            return AnswerOutcome::Escalate(reason);
                        }
                    };
                min_confidence = min_confidence.min(conf);
                let array = indices
                    .into_iter()
                    .map(|idx| JsonValue::String(values[idx].clone()))
                    .collect();
                built.insert(field_key, JsonValue::Array(array));
            }
            FieldPlan::Boolean {
                confident_name,
                value_name,
            } => {
                let Some(conf_entry) = answers.get(&confident_name) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                if !matches!(conf_entry.value, TypedAnswer::Boolean(true))
                    || conf_entry.confidence.self_reported < REVIEW_THRESHOLD
                {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                }
                let Some(val_entry) = answers.get(&value_name) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                let TypedAnswer::Boolean(val) = val_entry.value else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                if val_entry.confidence.self_reported < REVIEW_THRESHOLD {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                }
                min_confidence = min_confidence
                    .min(conf_entry.confidence.self_reported)
                    .min(val_entry.confidence.self_reported);
                built.insert(field_key, JsonValue::Bool(val));
            }
            FieldPlan::Number {
                confident_name,
                value_name,
                integer,
            } => {
                let Some(conf_entry) = answers.get(&confident_name) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                if !matches!(conf_entry.value, TypedAnswer::Boolean(true))
                    || conf_entry.confidence.self_reported < REVIEW_THRESHOLD
                {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                }
                let Some(val_entry) = answers.get(&value_name) else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                let TypedAnswer::Text(text) = &val_entry.value else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                if val_entry.confidence.self_reported < REVIEW_THRESHOLD {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                }
                let Ok(raw) = text.to_utf8() else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                };
                let Ok(parsed) = raw.trim().parse::<f64>() else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                };
                if !parsed.is_finite() || (integer && parsed.fract() != 0.0) {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
                }
                min_confidence = min_confidence
                    .min(conf_entry.confidence.self_reported)
                    .min(val_entry.confidence.self_reported);
                built.insert(field_key, JsonValue::Number(parsed));
            }
        }
    }
    let answer = form::Answer(built);
    if super::forms::validate_answer(form, &answer).is_err() {
        reviewer.record_escalated(session_id);
        return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
    }
    reviewer.record_approved(session_id);
    AnswerOutcome::Answered {
        value: answer,
        confidence: min_confidence,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn review_child_question(
    reviewer: &Reviewer,
    session_id: &SessionId,
    question_text: &LosslessString,
    question_data: Option<&domain::Json>,
    options: &[LosslessString],
    cancellation: &Cancellation,
    invocation_key: &str,
    progression: bool,
) -> AnswerOutcome<LosslessString> {
    let reviewer = reviewer.answer_scope(progression);
    if reviewer.is_circuit_open(session_id) {
        return AnswerOutcome::Escalate(session_review::Reason::Escalated);
    }
    let state = ObjectEncoder::new()
        .field("category", "subagent_question")
        .field("question", question_text)
        .optional("data", &question_data.map(DomainEncode::encode))
        .field("options", &options.to_vec())
        .finish();
    let use_options = !options.is_empty() && options.len() <= 253;
    let questions = if use_options {
        let mut choices: Vec<ChoiceOption> = options
            .iter()
            .enumerate()
            .map(|(idx, opt)| {
                ChoiceOption::text(format!("opt_{idx}"), opt.to_utf8().unwrap_or_default())
            })
            .collect();
        choices.push(ChoiceOption::text(
            CUSTOM_CHOICE,
            "Supply a custom answer in answer_text.",
        ));
        choices.push(ChoiceOption::text(
            ESCALATE_CHOICE,
            "Uncertain or requires user input; escalate.",
        ));
        vec![
            TypedQuestion::GradedChoice {
                name: "answer".to_owned(),
                instructions: format!(
                    "Subagent question: grade the best option >= {REVIEW_THRESHOLD} when supported by the parent task context or standard engineering defaults; reserve '{ESCALATE_CHOICE}' for genuine user-only preference or unrecoverable ambiguity."
                ),
                choices,
            },
            TypedQuestion::Text {
                name: "answer_text".to_owned(),
                instructions: format!(
                    "Provide custom answer text only if '{CUSTOM_CHOICE}' is chosen; otherwise refuse."
                ),
                max_length: None,
            },
        ]
    } else {
        vec![
            TypedQuestion::Boolean {
                name: "can_answer_confidently".to_owned(),
                instructions: "Can you provide a sound, safe answer to this subagent question from the current task context or standard engineering defaults?".to_owned(),
            },
            TypedQuestion::Text {
                name: "answer_text".to_owned(),
                instructions: "Provide the exact concise answer to the subagent question from context or sound defaults, or refuse only if truly unanswerable.".to_owned(),
                max_length: None,
            },
        ]
    };
    let decision_request = DecisionRequest {
        component: if progression {
            "auto.child_question"
        } else {
            "approve_for_me.child_question"
        },
        state,
        context: None,
        criteria: vec![
            "Answer child question decisively from parent task context and sound engineering defaults; escalate only on genuine user-only preference or unrecoverable ambiguity.".to_owned(),
        ],
        constraints: vec![],
        questions,
        escalation: EscalationPolicy::OnUncertainty,
        allow_read_tools: !progression,
        include_workspace_sidecar: false,
        invocation_key: Some(invocation_key.to_owned()),
        cache_policy: CachePolicy::UseSessionCache,
    };
    let result = match reviewer
        .engine
        .evaluate(decision_request, session_id, cancellation)
        .await
    {
        Ok(result) => result,
        Err(error) => {
            reviewer.record_escalated(session_id);
            return AnswerOutcome::Escalate(error.review_reason());
        }
    };
    let answers = &result.answers;
    if use_options {
        let Some(pairs) = answers.get("answer").and_then(|e| graded_pairs(&e.value)) else {
            reviewer.record_escalated(session_id);
            return AnswerOutcome::Escalate(session_review::Reason::InvalidOutput);
        };
        let (pick, conf) = match select_single_graded(&pairs, true) {
            Ok(ok) => ok,
            Err(reason) => {
                reviewer.record_escalated(session_id);
                return AnswerOutcome::Escalate(reason);
            }
        };
        return match pick {
            SinglePick::Option(idx) => match options.get(idx) {
                Some(label) => {
                    reviewer.record_approved(session_id);
                    AnswerOutcome::Answered {
                        value: label.clone(),
                        confidence: conf,
                    }
                }
                None => {
                    reviewer.record_escalated(session_id);
                    AnswerOutcome::Escalate(session_review::Reason::InvalidOutput)
                }
            },
            SinglePick::Custom => {
                let Some(val_entry) = answers.get("answer_text") else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                let TypedAnswer::Text(text) = &val_entry.value else {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::Escalated);
                };
                if val_entry.confidence.self_reported < REVIEW_THRESHOLD {
                    reviewer.record_escalated(session_id);
                    return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
                }
                reviewer.record_approved(session_id);
                AnswerOutcome::Answered {
                    value: text.clone(),
                    confidence: conf.min(val_entry.confidence.self_reported),
                }
            }
        };
    }
    let Some(conf_entry) = answers.get("can_answer_confidently") else {
        reviewer.record_escalated(session_id);
        return AnswerOutcome::Escalate(session_review::Reason::Escalated);
    };
    if !matches!(conf_entry.value, TypedAnswer::Boolean(true))
        || conf_entry.confidence.self_reported < REVIEW_THRESHOLD
    {
        reviewer.record_escalated(session_id);
        return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
    }
    let Some(val_entry) = answers.get("answer_text") else {
        reviewer.record_escalated(session_id);
        return AnswerOutcome::Escalate(session_review::Reason::Escalated);
    };
    let TypedAnswer::Text(text) = &val_entry.value else {
        reviewer.record_escalated(session_id);
        return AnswerOutcome::Escalate(session_review::Reason::Escalated);
    };
    if val_entry.confidence.self_reported < REVIEW_THRESHOLD {
        reviewer.record_escalated(session_id);
        return AnswerOutcome::Escalate(session_review::Reason::LowConfidence);
    }
    reviewer.record_approved(session_id);
    AnswerOutcome::Answered {
        value: text.clone(),
        confidence: conf_entry
            .confidence
            .self_reported
            .min(val_entry.confidence.self_reported),
    }
}
