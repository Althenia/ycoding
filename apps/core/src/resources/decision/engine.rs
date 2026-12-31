use super::{
    Budget, Error, EvalOptions, EvalResult, Invocation, Service,
    feedback::{Cohort, Contest, Decision, Delivery, Feedback, Observation, Settlement},
    judgment, workspace,
};
use crate::{
    process::guardrails::redact_value,
    session::{prompt_cache::sha256, usage_attribution::Attribution},
    tools::code_mode::Cancellation,
};
use std::{
    collections::BTreeMap, future::Future, path::PathBuf, pin::Pin, sync::Arc, time::Instant,
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonObject, JsonValue, LosslessString, ObjectEncoder, guardrail,
    model, session,
};

const CONFIDENCE_ESCALATION_THRESHOLD: f64 = 0.6;
const GRADE_MARGIN_THRESHOLD: f64 = 0.1;

thread_local! {
    static DECISION_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

pub fn in_decision_call() -> bool {
    DECISION_DEPTH.with(|depth| depth.get() > 0)
}

struct DecisionScope<F> {
    depth: u32,
    future: Pin<Box<F>>,
}

impl<F: Future> Future for DecisionScope<F> {
    type Output = F::Output;

    fn poll(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        struct Reset(u32);
        impl Drop for Reset {
            fn drop(&mut self) {
                DECISION_DEPTH.with(|cell| cell.set(self.0));
            }
        }
        let this = self.get_mut();
        let prev = DECISION_DEPTH.with(|cell| cell.replace(this.depth));
        let _reset = Reset(prev);
        this.future.as_mut().poll(cx)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChoiceOption {
    pub value: JsonValue,
    pub description: Option<String>,
}

impl ChoiceOption {
    pub fn text(value: impl Into<LosslessString>, description: impl Into<String>) -> Self {
        Self {
            value: JsonValue::String(value.into()),
            description: Some(description.into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScoreLevel {
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypedQuestion {
    Boolean {
        name: String,
        instructions: String,
    },
    Choice {
        name: String,
        instructions: String,
        choices: Vec<ChoiceOption>,
    },
    GradedChoice {
        name: String,
        instructions: String,
        choices: Vec<ChoiceOption>,
    },
    MultiSelect {
        name: String,
        instructions: String,
        choices: Vec<ChoiceOption>,
        min_items: Option<usize>,
        max_items: Option<usize>,
    },
    ScoreOrdinal {
        name: String,
        instructions: String,
        levels: Vec<ScoreLevel>,
    },
    ScoreNumeric {
        name: String,
        instructions: String,
        min: f64,
        max: f64,
    },
    Ranking {
        name: String,
        instructions: String,
        choices: Vec<ChoiceOption>,
        top_k: Option<usize>,
    },
    Text {
        name: String,
        instructions: String,
        max_length: Option<usize>,
    },
}

impl TypedQuestion {
    pub fn name(&self) -> &str {
        match self {
            Self::Boolean { name, .. }
            | Self::Choice { name, .. }
            | Self::GradedChoice { name, .. }
            | Self::MultiSelect { name, .. }
            | Self::ScoreOrdinal { name, .. }
            | Self::ScoreNumeric { name, .. }
            | Self::Ranking { name, .. }
            | Self::Text { name, .. } => name,
        }
    }

    fn instructions(&self) -> &str {
        match self {
            Self::Boolean { instructions, .. }
            | Self::Choice { instructions, .. }
            | Self::GradedChoice { instructions, .. }
            | Self::MultiSelect { instructions, .. }
            | Self::ScoreOrdinal { instructions, .. }
            | Self::ScoreNumeric { instructions, .. }
            | Self::Ranking { instructions, .. }
            | Self::Text { instructions, .. } => instructions,
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Boolean { .. } => "boolean",
            Self::Choice { .. } => "choice",
            Self::GradedChoice { .. } => "graded_choice",
            Self::MultiSelect { .. } => "multiselect",
            Self::ScoreOrdinal { .. } => "score_ordinal",
            Self::ScoreNumeric { .. } => "score_numeric",
            Self::Ranking { .. } => "ranking",
            Self::Text { .. } => "text",
        }
    }

    fn encode(&self) -> JsonValue {
        match self {
            Self::Boolean { name, instructions } => ObjectEncoder::new()
                .field("type", "predicate")
                .field("name", name.as_str())
                .field("instructions", instructions.as_str())
                .finish(),
            Self::Choice {
                name,
                instructions,
                choices,
            } => ObjectEncoder::new()
                .field("type", "choice")
                .field("name", name.as_str())
                .field("instructions", instructions.as_str())
                .field("grade", &false)
                .field("choices", &encode_choices(choices))
                .finish(),
            Self::GradedChoice {
                name,
                instructions,
                choices,
            } => ObjectEncoder::new()
                .field("type", "choice")
                .field("name", name.as_str())
                .field("instructions", instructions.as_str())
                .field("grade", &true)
                .field("choices", &encode_choices(choices))
                .finish(),
            Self::MultiSelect {
                name,
                instructions,
                choices,
                min_items,
                max_items,
            } => {
                let mut encoder = ObjectEncoder::new()
                    .field("type", "multiselect")
                    .field("name", name.as_str())
                    .field("instructions", instructions.as_str())
                    .field("choices", &encode_choices(choices));
                if let Some(min) = min_items {
                    encoder = encoder.field("minItems", &(*min as f64));
                }
                if let Some(max) = max_items {
                    encoder = encoder.field("maxItems", &(*max as f64));
                }
                encoder.finish()
            }
            Self::ScoreOrdinal {
                name,
                instructions,
                levels,
            } => {
                let encoded = levels
                    .iter()
                    .map(|level| {
                        ObjectEncoder::new()
                            .field("label", level.label.as_str())
                            .optional(
                                "description",
                                &level.description.as_deref().map(LosslessString::from),
                            )
                            .finish()
                    })
                    .collect::<Vec<_>>();
                ObjectEncoder::new()
                    .field("type", "score")
                    .field("name", name.as_str())
                    .field("instructions", instructions.as_str())
                    .field("levels", &encoded)
                    .finish()
            }
            Self::ScoreNumeric {
                name,
                instructions,
                min,
                max,
            } => ObjectEncoder::new()
                .field("type", "score")
                .field("name", name.as_str())
                .field("instructions", instructions.as_str())
                .field("min", min)
                .field("max", max)
                .finish(),
            Self::Ranking {
                name,
                instructions,
                choices,
                top_k,
            } => {
                let mut encoder = ObjectEncoder::new()
                    .field("type", "ranking")
                    .field("name", name.as_str())
                    .field("instructions", instructions.as_str())
                    .field("choices", &encode_choices(choices));
                if let Some(k) = top_k {
                    encoder = encoder.field("topK", &(*k as f64));
                }
                encoder.finish()
            }
            Self::Text {
                name,
                instructions,
                max_length,
            } => {
                let mut encoder = ObjectEncoder::new()
                    .field("type", "text")
                    .field("name", name.as_str())
                    .field("instructions", instructions.as_str());
                if let Some(limit) = max_length {
                    let clamped = (*limit).clamp(1, judgment::TEXT_LIMIT);
                    encoder = encoder.field("maxLength", &(clamped as f64));
                }
                encoder.finish()
            }
        }
    }
}

fn encode_choices(choices: &[ChoiceOption]) -> Vec<JsonValue> {
    choices
        .iter()
        .map(|choice| {
            ObjectEncoder::new()
                .field("value", &choice.value)
                .optional(
                    "description",
                    &choice.description.as_deref().map(LosslessString::from),
                )
                .finish()
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Confidence {
    pub self_reported: f64,
    pub calibrated: bool,
}

impl Confidence {
    pub fn uncalibrated(value: f64) -> Self {
        Self {
            self_reported: value,
            calibrated: false,
        }
    }

    pub fn deterministic() -> Self {
        Self {
            self_reported: 1.0,
            calibrated: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OptionGrade {
    pub choice: JsonValue,
    pub confidence: f64,
    pub evidence: LosslessString,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypedAnswer {
    Boolean(bool),
    Choice(JsonValue),
    Grades(Vec<guardrail::Grade>),
    GradedOptions(Vec<OptionGrade>),
    MultiSelect(Vec<JsonValue>),
    ScoreOrdinal(usize),
    ScoreNumeric(f64),
    Ranking(Vec<JsonValue>),
    Text(LosslessString),
    Abstain { reason: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedAnswer {
    pub value: TypedAnswer,
    pub confidence: Confidence,
}

impl ValidatedAnswer {
    pub fn outcome(&self) -> QuestionOutcome {
        match self.value {
            TypedAnswer::Abstain { .. } => QuestionOutcome::Abstained,
            _ if self.uncertain() => QuestionOutcome::Uncertain,
            _ => QuestionOutcome::Accepted,
        }
    }

    pub fn uncertain(&self) -> bool {
        let settled = |mut scores: Vec<f64>| {
            scores.sort_by(|a, b| b.total_cmp(a));
            let top = scores.first().copied().unwrap_or(0.0);
            let second = scores.get(1).copied().unwrap_or(0.0);
            top >= CONFIDENCE_ESCALATION_THRESHOLD && grade_margin_met(top, second)
        };
        match &self.value {
            TypedAnswer::Abstain { .. } => true,
            TypedAnswer::Grades(grades) => {
                !settled(grades.iter().map(|grade| grade.confidence.get()).collect())
            }
            TypedAnswer::GradedOptions(grades) => {
                !settled(grades.iter().map(|grade| grade.confidence).collect())
            }
            _ => self.confidence.self_reported < CONFIDENCE_ESCALATION_THRESHOLD,
        }
    }

    fn settle(&self, name: &str) -> judgment::Answer {
        let value = match &self.value {
            TypedAnswer::Boolean(value) => judgment::Value::Predicate(*value),
            TypedAnswer::Choice(value) => judgment::Value::Choice(value.clone()),
            TypedAnswer::Grades(grades) => judgment::Value::Grades(
                grades
                    .iter()
                    .map(|grade| judgment::Grade {
                        choice: grade.choice.encode(),
                        confidence: grade.confidence.get(),
                        evidence: grade.evidence.clone(),
                    })
                    .collect(),
            ),
            TypedAnswer::GradedOptions(grades) => judgment::Value::Grades(
                grades
                    .iter()
                    .map(|grade| judgment::Grade {
                        choice: grade.choice.clone(),
                        confidence: grade.confidence,
                        evidence: grade.evidence.clone(),
                    })
                    .collect(),
            ),
            TypedAnswer::MultiSelect(values) => judgment::Value::MultiSelect(values.clone()),
            TypedAnswer::ScoreOrdinal(value) => judgment::Value::Score(*value),
            TypedAnswer::ScoreNumeric(value) => judgment::Value::NumericScore(*value),
            TypedAnswer::Ranking(values) => judgment::Value::Ranking(values.clone()),
            TypedAnswer::Text(value) => judgment::Value::Text(value.clone()),
            TypedAnswer::Abstain { .. } => judgment::Value::Refusal,
        };
        let confidence = match value {
            judgment::Value::Grades(_) | judgment::Value::Refusal => 0.0,
            _ => self.confidence.self_reported,
        };
        judgment::Answer {
            name: name.into(),
            value,
            confidence,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EscalationPolicy {
    #[default]
    Never,
    OnUncertainty,
    SingleCall,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CachePolicy {
    #[default]
    UseSessionCache,
    Bypass,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionPath {
    Deterministic,
    System1,
    System2Escalated,
    Abstained,
}

impl ExecutionPath {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deterministic => "deterministic",
            Self::System1 => "system1",
            Self::System2Escalated => "system2_escalated",
            Self::Abstained => "abstained",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DecisionRequest {
    pub component: &'static str,
    pub state: JsonValue,
    pub context: Option<JsonValue>,
    pub criteria: Vec<String>,
    pub constraints: Vec<String>,
    pub questions: Vec<TypedQuestion>,
    pub escalation: EscalationPolicy,
    pub allow_read_tools: bool,
    pub include_workspace_sidecar: bool,
    pub invocation_key: Option<String>,
    pub cache_policy: CachePolicy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuestionOutcome {
    Accepted,
    Uncertain,
    Abstained,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answers(Vec<(String, ValidatedAnswer)>);

impl Answers {
    pub fn get(&self, name: &str) -> Option<&ValidatedAnswer> {
        self.0
            .iter()
            .find(|(answered, _)| answered == name)
            .map(|(_, answer)| answer)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &ValidatedAnswer)> {
        self.0.iter().map(|(name, answer)| (name.as_str(), answer))
    }

    pub fn values(&self) -> impl Iterator<Item = &ValidatedAnswer> {
        self.0.iter().map(|(_, answer)| answer)
    }

    pub fn outcomes(&self) -> impl Iterator<Item = (&str, QuestionOutcome)> {
        self.iter().map(|(name, answer)| (name, answer.outcome()))
    }
}

impl std::ops::Index<&str> for Answers {
    type Output = ValidatedAnswer;

    fn index(&self, name: &str) -> &ValidatedAnswer {
        self.get(name).expect("an answer for every question")
    }
}

impl FromIterator<(String, ValidatedAnswer)> for Answers {
    fn from_iter<T: IntoIterator<Item = (String, ValidatedAnswer)>>(answers: T) -> Self {
        Self(answers.into_iter().collect())
    }
}

#[derive(Clone, Debug)]
pub struct DecisionOutcome {
    pub answers: Answers,
    pub path: ExecutionPath,
    pub model: Option<model::Ref>,
    pub system2_model: Option<model::Ref>,
    pub latency_ms: u64,
    pub tokens: Option<JsonValue>,
    pub tokens_complete: bool,
    pub cached: bool,
    pub escalated: bool,
    pub validation_failures: u32,
    pub abstained: bool,
    pub sidecar_used: bool,
    pub escalation_failure: Option<Error>,
}

pub struct BackendCall {
    pub input: JsonValue,
    pub session_id: session::Id,
    pub cancellation: Cancellation,
    pub invocation_key: Option<String>,
    pub with_tools: bool,
    pub model_override: Option<model::Ref>,
    pub sidecar: Option<String>,
    pub workspace: Option<workspace::Workspace>,
    pub purpose: String,
    pub bypass_cache: bool,
    pub budget: Budget,
}

pub struct BackendResponse {
    pub output: JsonValue,
    pub model: Option<model::Ref>,
    pub usage: Option<JsonValue>,
    pub usage_complete: bool,
    pub cached: bool,
    pub validation_failures: u32,
}

pub type BackendFuture = Pin<Box<dyn Future<Output = Result<BackendResponse, Error>> + Send>>;

pub trait EngineBackend: Send + Sync {
    fn evaluate(&self, call: BackendCall) -> BackendFuture;
    fn system2_candidate(
        &self,
        _session_id: &session::Id,
        _system1: Option<&model::Ref>,
    ) -> Option<model::Ref> {
        None
    }
    fn ranking_model(&self, _session_id: &session::Id) -> Option<model::Ref> {
        None
    }
    fn session_directory(&self, _session_id: &session::Id) -> Option<PathBuf> {
        None
    }
}

struct ServiceEngineBackend {
    service: Arc<Service>,
    progression: bool,
}

impl EngineBackend for ServiceEngineBackend {
    fn evaluate(&self, call: BackendCall) -> BackendFuture {
        let service = self.service.clone();
        let progression = self.progression;
        Box::pin(async move {
            let input = if progression {
                redact_value(&call.input)
            } else {
                call.input
            };
            let EvalResult {
                output,
                model,
                usage,
                usage_complete,
                cached,
                validation_failures,
            } = service
                .evaluate_with_options(
                    &input,
                    Invocation {
                        session_id: &call.session_id,
                        input_id: None,
                        cancellation: &call.cancellation,
                        attribution: Attribution::Unset,
                        invocation_key: call.invocation_key.as_deref(),
                    },
                    EvalOptions {
                        with_tools: call.with_tools,
                        model_override: call.model_override,
                        sidecar: call.sidecar,
                        workspace: call.workspace,
                        purpose: Some(call.purpose),
                        bypass_cache: call.bypass_cache,
                        progression,
                        budget: Some(call.budget),
                    },
                )
                .await?;
            Ok(BackendResponse {
                output,
                model,
                usage,
                usage_complete,
                cached,
                validation_failures,
            })
        })
    }

    fn system2_candidate(
        &self,
        session_id: &session::Id,
        system1: Option<&model::Ref>,
    ) -> Option<model::Ref> {
        if self.progression {
            return None;
        }
        self.service.system2_candidate(session_id, system1)
    }

    fn ranking_model(&self, session_id: &session::Id) -> Option<model::Ref> {
        let session = self.service.store.get_cached(session_id).ok()??;
        super::selection(
            &self.service.models,
            &self.service.agents.snapshot(),
            &session.info,
            &EvalOptions {
                progression: self.progression,
                ..EvalOptions::default()
            },
        )
    }

    fn session_directory(&self, session_id: &session::Id) -> Option<PathBuf> {
        self.service.session_directory(session_id)
    }
}

#[derive(Clone)]
pub struct DecisionEngine {
    backend: Arc<dyn EngineBackend>,
    feedback: Arc<Feedback>,
}

impl DecisionEngine {
    pub fn new(service: Arc<Service>) -> Self {
        service.feedback.follow(&service.store.client);
        Self {
            feedback: service.feedback.clone(),
            backend: Arc::new(ServiceEngineBackend {
                service,
                progression: false,
            }),
        }
    }

    pub(crate) fn for_progression(service: Arc<Service>) -> Self {
        Self {
            feedback: service.feedback.clone(),
            backend: Arc::new(ServiceEngineBackend {
                service,
                progression: true,
            }),
        }
    }

    pub fn with_backend(backend: Arc<dyn EngineBackend>) -> Self {
        Self {
            backend,
            feedback: Arc::default(),
        }
    }

    pub(crate) async fn ranking_off(&self, session: &session::Id, basis: &Basis) -> bool {
        if !self
            .feedback
            .has_disabled_ranking(basis.component, &basis.version)
        {
            return false;
        }
        let backend = self.backend.clone();
        let id = session.clone();
        let model = crate::exec::spawn_read_blocking(move || backend.ranking_model(&id)).await;
        match model {
            Ok(model) => self.feedback.off(&basis.cohort(model.as_ref())),
            Err(_) => true,
        }
    }

    pub(crate) fn assess_local_recall(
        &self,
        session: &session::Id,
        input: super::workflows::LocalRecall<'_>,
        cancellation: &Cancellation,
    ) -> Option<super::workflows::Proposal> {
        super::workflows::assess_local_recall(&self.feedback, session, input, cancellation)
    }

    pub(crate) fn applies(&self, session: &session::Id, cohort: &Cohort) -> bool {
        session
            .as_lossless()
            .as_str()
            .is_some_and(|id| self.feedback.applies(id, cohort))
    }

    pub(crate) fn recalled(&self, contest: Contest, delivery: Delivery<'_>) {
        self.feedback.recalled(contest, delivery);
    }

    pub(crate) fn observe_recall(
        &self,
        session: &session::Id,
        prompt: &ycoding_schema::session_message::Id,
        observation: Observation<'_>,
    ) {
        if let (Some(owner), Some(input)) = (
            session.as_lossless().as_str(),
            prompt.as_lossless().as_str(),
        ) {
            self.feedback.observe(owner, input, observation);
        }
    }

    pub(crate) fn ranks(
        &self,
        session: &session::Id,
        basis: &Basis,
        outcome: &DecisionOutcome,
        ranked_out: Vec<String>,
        usual_out: Vec<String>,
    ) -> bool {
        let ranked = self.feedback.ranks(Contest {
            identity: basis.identity.clone(),
            session: session.as_lossless().to_utf8().unwrap_or_default(),
            cohort: basis.cohort(outcome.model.as_ref()),
            ranked_out,
            usual_out,
        });
        self.feedback.save_later();
        ranked
    }

    pub(crate) fn watches(
        &self,
        session: &session::Id,
        basis: &Basis,
        outcome: &DecisionOutcome,
        ranked_out: Vec<String>,
        usual_out: Vec<String>,
    ) {
        self.feedback.watches(Contest {
            identity: basis.identity.clone(),
            session: session.as_lossless().to_utf8().unwrap_or_default(),
            cohort: basis.cohort(outcome.model.as_ref()),
            ranked_out,
            usual_out,
        });
        self.feedback.save_later();
    }

    pub(crate) fn needed(&self, session: &session::Id, workflow: &str, item: &str) {
        let session = session.as_lossless().to_utf8().unwrap_or_default();
        if self.feedback.needed(&session, workflow, item) {
            self.feedback.save_later();
        }
    }

    fn remember(
        &self,
        session: &session::Id,
        basis: Basis,
        latency_ms: u64,
        outcome: &Result<DecisionOutcome, Error>,
    ) {
        let settled = outcome.as_ref().ok();
        if settled.is_some_and(|outcome| outcome.model.is_none()) {
            return;
        }
        self.feedback.record(Decision {
            cohort: basis.cohort(settled.and_then(|outcome| outcome.model.as_ref())),
            identity: basis.identity,
            session: session.as_lossless().to_utf8().unwrap_or_default(),
            settlement: match outcome {
                Ok(outcome) if any_abstained(&outcome.answers) => Settlement::Abstained,
                Ok(outcome)
                    if outcome.escalation_failure.is_some()
                        || needs_escalation(&outcome.answers) =>
                {
                    Settlement::Unresolved
                }
                Ok(_) => Settlement::Answered,
                Err(Error::Cancelled) => Settlement::Cancelled,
                Err(_) => Settlement::Failed,
            },
            cached: settled.is_some_and(|outcome| outcome.cached),
            latency_ms,
            validation_failures: settled.map_or(0, |outcome| outcome.validation_failures),
            escalated: settled.is_some_and(|outcome| outcome.escalated),
            tokens: settled
                .and_then(|outcome| outcome.tokens.as_ref())
                .and_then(total_tokens),
            tokens_complete: settled.is_some_and(|outcome| outcome.tokens_complete),
        });
        self.feedback.save_later();
    }

    pub async fn evaluate(
        &self,
        request: DecisionRequest,
        session_id: &session::Id,
        cancellation: &Cancellation,
    ) -> Result<DecisionOutcome, Error> {
        self.evaluate_with_deterministic(request, session_id, cancellation, |_| None)
            .await
    }

    pub async fn evaluate_with_deterministic<F>(
        &self,
        request: DecisionRequest,
        session_id: &session::Id,
        cancellation: &Cancellation,
        deterministic_fn: F,
    ) -> Result<DecisionOutcome, Error>
    where
        F: FnOnce(&DecisionRequest) -> Option<BTreeMap<String, ValidatedAnswer>>,
    {
        let started = Instant::now();
        let basis = request.basis();
        let outcome = self
            .settle(request, session_id, cancellation, deterministic_fn)
            .await;
        self.remember(
            session_id,
            basis,
            started.elapsed().as_millis() as u64,
            &outcome,
        );
        outcome
    }

    async fn settle<F>(
        &self,
        request: DecisionRequest,
        session_id: &session::Id,
        cancellation: &Cancellation,
        deterministic_fn: F,
    ) -> Result<DecisionOutcome, Error>
    where
        F: FnOnce(&DecisionRequest) -> Option<BTreeMap<String, ValidatedAnswer>>,
    {
        let started = Instant::now();
        let types = request
            .questions
            .iter()
            .map(TypedQuestion::kind_label)
            .collect::<Vec<_>>()
            .join(",");

        if in_decision_call() {
            let answers = abstained_map(&request.questions, Some("recursive-decision-blocked"));
            let outcome = DecisionOutcome {
                answers,
                path: ExecutionPath::Abstained,
                model: None,
                system2_model: None,
                latency_ms: started.elapsed().as_millis() as u64,
                tokens: None,
                tokens_complete: true,
                cached: false,
                escalated: false,
                validation_failures: 0,
                abstained: true,
                sidecar_used: false,
                escalation_failure: None,
            };
            log_outcome(request.component, &types, &outcome);
            return Ok(outcome);
        }

        let envelope = build_envelope(&request);
        let contract = contract(&envelope)?;
        if let Some(answers) = deterministic_fn(&request)
            && request
                .questions
                .iter()
                .all(|question| answers.contains_key(question.name()))
        {
            admitted_deterministic(&contract, &answers)?;
            let mut answers = answers;
            let answers = request
                .questions
                .iter()
                .filter_map(|question| answers.remove_entry(question.name()))
                .collect::<Answers>();
            let abstained = any_abstained(&answers);
            let outcome = DecisionOutcome {
                answers,
                path: if abstained {
                    ExecutionPath::Abstained
                } else {
                    ExecutionPath::Deterministic
                },
                model: None,
                system2_model: None,
                latency_ms: started.elapsed().as_millis() as u64,
                tokens: None,
                tokens_complete: true,
                cached: false,
                escalated: false,
                validation_failures: 0,
                abstained,
                sidecar_used: false,
                escalation_failure: None,
            };
            log_outcome(request.component, &types, &outcome);
            return Ok(outcome);
        }

        let budget = match request.escalation {
            EscalationPolicy::SingleCall => Budget::single(),
            _ if request.allow_read_tools => Budget::inspected(),
            _ => Budget::plain(),
        };
        let purpose = format!("{}:{}", request.component, request.version());
        let backend = self.backend.clone();
        let session_owned = session_id.clone();
        let cancel_owned = cancellation.clone();
        let outcome = DecisionScope {
            depth: 1,
            future: Box::pin(async move {
                let bypass_cache = request.cache_policy == CachePolicy::Bypass;
                let look = async || {
                    if !request.include_workspace_sidecar && !request.allow_read_tools {
                        return (None, None);
                    }
                    let Some(directory) = backend.session_directory(&session_owned) else {
                        return (None, None);
                    };
                    match workspace::read(&directory).await {
                        Some(seen) => (
                            seen.text.filter(|_| request.include_workspace_sidecar),
                            Some(seen.workspace),
                        ),
                        None => (None, None),
                    }
                };
                let ask = |sidecar: Option<String>, workspace: Option<workspace::Workspace>| {
                    backend.evaluate(BackendCall {
                        input: envelope.clone(),
                        session_id: session_owned.clone(),
                        cancellation: cancel_owned.clone(),
                        invocation_key: request.invocation_key.clone(),
                        with_tools: request.allow_read_tools,
                        model_override: None,
                        sidecar,
                        workspace,
                        purpose: purpose.clone(),
                        bypass_cache,
                        budget: budget.clone(),
                    })
                };
                let (mut sidecar, mut workspace) = look().await;
                let mut s1_result = ask(sidecar.clone(), workspace.clone()).await;
                let stale = matches!(s1_result, Err(Error::Stale));
                if stale && !budget.exhausted() {
                    (sidecar, workspace) = look().await;
                    s1_result = ask(sidecar.clone(), workspace.clone()).await;
                }
                let sidecar_used = sidecar.is_some();

                let s1 = match s1_result {
                    Ok(response) => response,
                    Err(error) => {
                        tracing::warn!(
                            component = request.component,
                            decision_types = types.as_str(),
                            execution_path = ExecutionPath::Abstained.as_str(),
                            latency_ms = started.elapsed().as_millis() as u64,
                            error = ?error,
                            "decision engine stage 1 failed"
                        );
                        return Err(error);
                    }
                };

                let total_validation_failures = s1.validation_failures;
                let s1_answers = parse_typed_answers(&contract, &s1.output)?;
                let uncertain = needs_escalation(&s1_answers);

                let mut escalation_failure = None;
                let mut usage = observed_usage(&s1);
                let mut cached = s1.cached;
                if let Some((known, complete)) = budget.take_usage() {
                    usage = merge_usage(usage, Usage { known, complete });
                    cached = false;
                }
                if request.escalation == EscalationPolicy::OnUncertainty
                    && uncertain
                    && let Some(s2_candidate) =
                        backend.system2_candidate(&session_owned, s1.model.as_ref())
                {
                    let s2_key = request
                        .invocation_key
                        .as_ref()
                        .map(|key| format!("{key}:s2"));
                    let s2 = if budget.exhausted() {
                        Err(Error::Unavailable)
                    } else {
                        backend
                            .evaluate(BackendCall {
                                input: envelope,
                                session_id: session_owned,
                                cancellation: cancel_owned,
                                invocation_key: s2_key,
                                with_tools: request.allow_read_tools,
                                model_override: Some(s2_candidate.clone()),
                                sidecar,
                                workspace,
                                purpose,
                                bypass_cache,
                                budget: budget.clone(),
                            })
                            .await
                    };
                    if let Ok(stage) = &s2 {
                        usage = merge_usage(usage, observed_usage(stage));
                    } else if let Some((known, complete)) = budget.take_usage() {
                        usage = merge_usage(usage, Usage { known, complete });
                        cached = false;
                    } else {
                        usage.complete = false;
                    }
                    let s2 = s2.and_then(|s2| {
                        parse_typed_answers(&contract, &s2.output).map(|answers| (s2, answers))
                    });
                    match s2 {
                        Ok((s2, s2_answers)) => {
                            let abstained = any_abstained(&s2_answers);
                            let outcome = DecisionOutcome {
                                answers: s2_answers,
                                path: ExecutionPath::System2Escalated,
                                model: s1.model,
                                system2_model: s2.model.or(Some(s2_candidate)),
                                latency_ms: started.elapsed().as_millis() as u64,
                                tokens: usage.known,
                                tokens_complete: usage.complete,
                                cached: cached && s2.cached,
                                escalated: true,
                                validation_failures: total_validation_failures
                                    + s2.validation_failures,
                                abstained,
                                sidecar_used,
                                escalation_failure: None,
                            };
                            log_outcome(request.component, &types, &outcome);
                            return Ok(outcome);
                        }
                        Err(Error::Cancelled) => return Err(Error::Cancelled),
                        Err(error) => escalation_failure = Some(error),
                    }
                }

                let abstained = escalation_failure.is_some() || any_abstained(&s1_answers);
                let path = if abstained {
                    ExecutionPath::Abstained
                } else {
                    ExecutionPath::System1
                };
                let outcome = DecisionOutcome {
                    answers: s1_answers,
                    path,
                    model: s1.model,
                    system2_model: None,
                    latency_ms: started.elapsed().as_millis() as u64,
                    tokens: usage.known,
                    tokens_complete: usage.complete,
                    cached,
                    escalated: false,
                    validation_failures: total_validation_failures,
                    abstained,
                    sidecar_used,
                    escalation_failure,
                };
                log_outcome(request.component, &types, &outcome);
                Ok(outcome)
            }),
        }
        .await?;

        Ok(outcome)
    }
}

#[derive(Clone)]
pub(crate) struct Basis {
    identity: String,
    component: &'static str,
    version: String,
}

impl Basis {
    pub(crate) fn identity(&self) -> &str {
        &self.identity
    }

    pub(super) fn cohort(&self, model: Option<&model::Ref>) -> Cohort {
        Cohort {
            workflow: self.component.to_owned(),
            version: self.version.clone(),
            model: model.map(model_label).unwrap_or_default(),
        }
    }
}

impl DecisionRequest {
    pub(crate) fn basis(&self) -> Basis {
        let version = self.version();
        let evidence = ycoding_schema::stringify_json(&build_envelope(self));
        Basis {
            identity: sha256(&format!("{}\n{version}\n{evidence}", self.component)),
            component: self.component,
            version,
        }
    }

    fn version(&self) -> String {
        let text = self
            .criteria
            .iter()
            .chain(&self.constraints)
            .map(String::as_str)
            .chain(
                self.questions
                    .iter()
                    .flat_map(|q| [q.kind_label(), q.name(), q.instructions()]),
            )
            .collect::<Vec<_>>()
            .join("\n");
        sha256(&text)[..8].to_owned()
    }
}

fn model_label(model: &model::Ref) -> String {
    format!(
        "{}/{}",
        model.provider_id.0.to_utf8().unwrap_or_default(),
        model.id.to_utf8().unwrap_or_default()
    )
}

fn token_counts(usage: &JsonValue) -> Option<[Option<u64>; 5]> {
    let JsonValue::Object(usage) = usage else {
        return None;
    };
    let number = |usage: &JsonObject, key: &str| match usage.get(&key.into()) {
        Some(JsonValue::Number(value))
            if *value >= 0.0 && value.fract() == 0.0 && *value <= 9_007_199_254_740_991.0 =>
        {
            Some(*value as u64)
        }
        _ => None,
    };
    let cache = |key| match usage.get(&"cache".into()) {
        Some(JsonValue::Object(cache)) => number(cache, key),
        _ => None,
    };
    Some([
        number(usage, "input"),
        number(usage, "output"),
        number(usage, "reasoning"),
        cache("read"),
        cache("write"),
    ])
}

fn total_tokens(usage: &JsonValue) -> Option<u64> {
    token_counts(usage)?
        .into_iter()
        .flatten()
        .reduce(u64::saturating_add)
}

fn observed_usage(stage: &BackendResponse) -> Usage {
    let counts = stage.usage.as_ref().and_then(token_counts);
    let reported = counts.is_some_and(|values| values.iter().any(Option::is_some));
    Usage {
        known: stage.usage.clone().filter(|_| reported),
        complete: stage.usage_complete
            && (stage.cached && stage.usage.is_none()
                || counts.is_some_and(|values| values.iter().all(Option::is_some))),
    }
}

fn log_outcome(component: &str, decision_types: &str, outcome: &DecisionOutcome) {
    let model_id = outcome
        .model
        .as_ref()
        .map(model_label)
        .unwrap_or_else(|| "none".to_owned());
    tracing::info!(
        component,
        decision_types,
        execution_path = outcome.path.as_str(),
        model = model_id.as_str(),
        latency_ms = outcome.latency_ms,
        cached = outcome.cached,
        validation_failures = outcome.validation_failures,
        abstained = outcome.abstained,
        escalated = outcome.escalated,
        sidecar_used = outcome.sidecar_used,
        escalation_failure = ?outcome.escalation_failure,
        "decision engine settled"
    );
}

fn contract(envelope: &JsonValue) -> Result<judgment::Request, Error> {
    let JsonValue::Object(root) = envelope else {
        return Err(Error::InvalidRequest);
    };
    judgment::Request::decode(root.get(&"request".into()).ok_or(Error::InvalidRequest)?)
}

fn build_envelope(request: &DecisionRequest) -> JsonValue {
    let mut state = ObjectEncoder::new().field("candidate", &redact_value(&request.state));
    if let Some(context) = &request.context {
        state = state.field("context", &redact_value(context));
    }
    if !request.criteria.is_empty() {
        let encoded = request
            .criteria
            .iter()
            .map(|item| JsonValue::String(item.as_str().into()))
            .collect::<Vec<_>>();
        state = state.field("criteria", &encoded);
    }
    if !request.constraints.is_empty() {
        let encoded = request
            .constraints
            .iter()
            .map(|item| JsonValue::String(item.as_str().into()))
            .collect::<Vec<_>>();
        state = state.field("constraints", &encoded);
    }
    let questions = request
        .questions
        .iter()
        .map(TypedQuestion::encode)
        .collect::<Vec<_>>();
    ObjectEncoder::new()
        .field("provider", "agent")
        .field(
            "request",
            &ObjectEncoder::new()
                .field("state", &state.finish())
                .field("questions", &questions)
                .finish(),
        )
        .finish()
}

fn abstained_map(questions: &[TypedQuestion], reason: Option<&str>) -> Answers {
    questions
        .iter()
        .map(|question| {
            (
                question.name().to_owned(),
                ValidatedAnswer {
                    value: TypedAnswer::Abstain {
                        reason: reason.map(ToOwned::to_owned),
                    },
                    confidence: Confidence::uncalibrated(0.0),
                },
            )
        })
        .collect()
}

fn any_abstained(answers: &Answers) -> bool {
    answers
        .values()
        .any(|answer| matches!(answer.value, TypedAnswer::Abstain { .. }))
}

fn needs_escalation(answers: &Answers) -> bool {
    answers.values().any(ValidatedAnswer::uncertain)
}

pub(crate) fn grade_margin_met(top: f64, second: f64) -> bool {
    top + f64::EPSILON >= second + GRADE_MARGIN_THRESHOLD
}

fn parse_typed_answers(request: &judgment::Request, output: &JsonValue) -> Result<Answers, Error> {
    let JsonValue::Object(root) = output else {
        return Err(Error::InvalidOutput);
    };
    let Some(JsonValue::Object(response)) = root.get(&"response".into()) else {
        return Err(Error::InvalidOutput);
    };
    let answers = response
        .get(&"answers".into())
        .ok_or(Error::InvalidOutput)?;
    request
        .answers(answers)?
        .into_iter()
        .map(|answer| {
            let name = answer.name.to_utf8().map_err(|_| Error::InvalidOutput)?;
            Ok((name, ValidatedAnswer::from(answer)))
        })
        .collect()
}

fn admitted_deterministic(
    request: &judgment::Request,
    answers: &BTreeMap<String, ValidatedAnswer>,
) -> Result<(), Error> {
    let encoded = answers
        .iter()
        .map(|(name, answer)| answer.settle(name).encode())
        .collect();
    request.answers(&JsonValue::Array(encoded))?;
    Ok(())
}

impl From<judgment::Answer> for ValidatedAnswer {
    fn from(answer: judgment::Answer) -> Self {
        let mut confidence = answer.confidence;
        let value = match answer.value {
            judgment::Value::Predicate(value) => TypedAnswer::Boolean(value),
            judgment::Value::Choice(value) => TypedAnswer::Choice(value),
            judgment::Value::Grades(grades) => {
                confidence = grades
                    .iter()
                    .map(|grade| grade.confidence)
                    .fold(0.0, f64::max);
                guardrail_grades(&grades).map_or_else(
                    || {
                        TypedAnswer::GradedOptions(
                            grades
                                .iter()
                                .map(|grade| OptionGrade {
                                    choice: grade.choice.clone(),
                                    confidence: grade.confidence,
                                    evidence: grade.evidence.clone(),
                                })
                                .collect(),
                        )
                    },
                    TypedAnswer::Grades,
                )
            }
            judgment::Value::MultiSelect(values) => TypedAnswer::MultiSelect(values),
            judgment::Value::Score(value) => TypedAnswer::ScoreOrdinal(value),
            judgment::Value::NumericScore(value) => TypedAnswer::ScoreNumeric(value),
            judgment::Value::Ranking(values) => TypedAnswer::Ranking(values),
            judgment::Value::Text(value) => TypedAnswer::Text(value),
            judgment::Value::Refusal => TypedAnswer::Abstain { reason: None },
        };
        Self {
            value,
            confidence: Confidence::uncalibrated(confidence),
        }
    }
}

fn guardrail_grades(grades: &[judgment::Grade]) -> Option<Vec<guardrail::Grade>> {
    grades
        .iter()
        .map(|grade| {
            Some(guardrail::Grade {
                choice: guardrail::DecisionChoice::decode(&grade.choice).ok()?,
                confidence: guardrail::Confidence::new(grade.confidence).ok()?,
                evidence: grade.evidence.clone(),
            })
        })
        .collect()
}

struct Usage {
    known: Option<JsonValue>,
    complete: bool,
}

fn merge_usage(first: Usage, second: Usage) -> Usage {
    let (first, second) = match (first, second) {
        (
            Usage {
                known: Some(JsonValue::Object(first)),
                complete: true,
            },
            Usage {
                known: Some(JsonValue::Object(second)),
                complete: true,
            },
        ) => (first, second),
        (
            Usage {
                known: None,
                complete: true,
            },
            other,
        )
        | (
            other,
            Usage {
                known: None,
                complete: true,
            },
        ) => return other,
        (first, second) => {
            let known = match (first.known, second.known) {
                (Some(JsonValue::Object(first)), Some(JsonValue::Object(second))) => {
                    Some(added(&first, &second).0)
                }
                (known, None) | (None, known) | (known, _) => known,
            };
            return Usage {
                known,
                complete: false,
            };
        }
    };
    let (known, complete) = added(&first, &second);
    Usage {
        known: Some(known),
        complete,
    }
}

fn added(first: &JsonObject, second: &JsonObject) -> (JsonValue, bool) {
    let number = |map: Option<&JsonObject>, key: &str| match map?.get(&key.into()) {
        Some(JsonValue::Number(value)) => Some(*value),
        _ => None,
    };
    let sum = |first: Option<f64>, second: Option<f64>| {
        (first.is_some() || second.is_some())
            .then(|| first.unwrap_or_default() + second.unwrap_or_default())
    };
    let nested = |map: &JsonObject| match map.get(&"cache".into()) {
        Some(JsonValue::Object(cache)) => Some(cache.clone()),
        _ => None,
    };
    let caches = [nested(first), nested(second)];
    let mut complete = true;
    let mut add = |first: Option<f64>, second: Option<f64>| {
        complete &= first.is_some() && second.is_some();
        sum(first, second)
    };
    let mut total = ObjectEncoder::new();
    for key in ["input", "output", "reasoning"] {
        total = total.optional(
            key,
            &add(number(Some(first), key), number(Some(second), key)),
        );
    }
    let mut cache = ObjectEncoder::new();
    for key in ["read", "write"] {
        cache = cache.optional(
            key,
            &add(
                number(caches[0].as_ref(), key),
                number(caches[1].as_ref(), key),
            ),
        );
    }
    let total = total.field("cache", &cache.finish()).finish();
    (total, complete)
}
