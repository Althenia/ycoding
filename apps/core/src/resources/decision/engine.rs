use super::{Error, EvalOptions, EvalResult, Invocation, Service, judgment};
use crate::{
    process::guardrails::redact_value, session::usage_attribution::Attribution,
    tools::code_mode::Cancellation,
};
use std::{
    collections::BTreeMap,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};
use ycoding_schema::{
    DomainDecode, JsonObject, JsonValue, LosslessString, ObjectEncoder, guardrail, model, session,
};

const SIDECAR_TIMEOUT: Duration = Duration::from_millis(500);
const SIDECAR_BYTE_LIMIT: usize = 2048;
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EscalationPolicy {
    #[default]
    Never,
    OnUncertainty,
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

#[derive(Clone, Debug)]
pub struct DecisionOutcome {
    pub answers: BTreeMap<String, ValidatedAnswer>,
    pub path: ExecutionPath,
    pub model: Option<model::Ref>,
    pub system2_model: Option<model::Ref>,
    pub latency_ms: u64,
    pub tokens: Option<JsonValue>,
    pub cached: bool,
    pub escalated: bool,
    pub validation_failures: u32,
    pub abstained: bool,
    pub sidecar_used: bool,
}

pub struct BackendCall {
    pub input: JsonValue,
    pub session_id: session::Id,
    pub cancellation: Cancellation,
    pub invocation_key: Option<String>,
    pub with_tools: bool,
    pub model_override: Option<model::Ref>,
    pub sidecar: Option<String>,
    pub bypass_cache: bool,
}

pub struct BackendResponse {
    pub output: JsonValue,
    pub model: Option<model::Ref>,
    pub usage: Option<JsonValue>,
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
                        bypass_cache: call.bypass_cache,
                        progression,
                    },
                )
                .await?;
            Ok(BackendResponse {
                output,
                model,
                usage,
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

    fn session_directory(&self, session_id: &session::Id) -> Option<PathBuf> {
        self.service.session_directory(session_id)
    }
}

#[derive(Clone)]
pub struct DecisionEngine {
    backend: Arc<dyn EngineBackend>,
}

impl DecisionEngine {
    pub fn new(service: Arc<Service>) -> Self {
        Self {
            backend: Arc::new(ServiceEngineBackend {
                service,
                progression: false,
            }),
        }
    }

    pub(crate) fn for_progression(service: Arc<Service>) -> Self {
        Self {
            backend: Arc::new(ServiceEngineBackend {
                service,
                progression: true,
            }),
        }
    }

    pub fn with_backend(backend: Arc<dyn EngineBackend>) -> Self {
        Self { backend }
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
                cached: false,
                escalated: false,
                validation_failures: 0,
                abstained: true,
                sidecar_used: false,
            };
            log_outcome(request.component, &types, &outcome);
            return Ok(outcome);
        }

        if let Some(answers) = deterministic_fn(&request)
            && request
                .questions
                .iter()
                .all(|question| answers.contains_key(question.name()))
        {
            let outcome = DecisionOutcome {
                answers,
                path: ExecutionPath::Deterministic,
                model: None,
                system2_model: None,
                latency_ms: started.elapsed().as_millis() as u64,
                tokens: None,
                cached: false,
                escalated: false,
                validation_failures: 0,
                abstained: false,
                sidecar_used: false,
            };
            log_outcome(request.component, &types, &outcome);
            return Ok(outcome);
        }

        let envelope = build_envelope(&request);
        let backend = self.backend.clone();
        let session_owned = session_id.clone();
        let cancel_owned = cancellation.clone();
        let outcome = DecisionScope {
            depth: 1,
            future: Box::pin(async move {
                let sidecar = if request.include_workspace_sidecar {
                    match backend.session_directory(&session_owned) {
                        Some(dir) => workspace_sidecar(&dir).await,
                        None => None,
                    }
                } else {
                    None
                };
                let sidecar_used = sidecar.is_some();
                let bypass_cache = request.cache_policy == CachePolicy::Bypass;

                let s1_result = backend
                    .evaluate(BackendCall {
                        input: envelope.clone(),
                        session_id: session_owned.clone(),
                        cancellation: cancel_owned.clone(),
                        invocation_key: request.invocation_key.clone(),
                        with_tools: request.allow_read_tools,
                        model_override: None,
                        sidecar: sidecar.clone(),
                        bypass_cache,
                    })
                    .await;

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

                let mut total_validation_failures = s1.validation_failures;
                let s1_answers = parse_typed_answers(&request.questions, &s1.output)?;
                let uncertain = needs_escalation(&s1_answers);

                if request.escalation == EscalationPolicy::OnUncertainty
                    && uncertain
                    && let Some(s2_candidate) =
                        backend.system2_candidate(&session_owned, s1.model.as_ref())
                {
                    let s2_key = request
                        .invocation_key
                        .as_ref()
                        .map(|key| format!("{key}:s2"));
                    let s2_result = backend
                        .evaluate(BackendCall {
                            input: envelope,
                            session_id: session_owned,
                            cancellation: cancel_owned,
                            invocation_key: s2_key,
                            with_tools: request.allow_read_tools,
                            model_override: Some(s2_candidate.clone()),
                            sidecar,
                            bypass_cache,
                        })
                        .await;
                    if let Ok(s2) = s2_result {
                        total_validation_failures += s2.validation_failures;
                        if let Ok(s2_answers) = parse_typed_answers(&request.questions, &s2.output)
                        {
                            let abstained = any_abstained(&s2_answers);
                            let outcome = DecisionOutcome {
                                answers: s2_answers,
                                path: ExecutionPath::System2Escalated,
                                model: s1.model,
                                system2_model: s2.model.or(Some(s2_candidate)),
                                latency_ms: started.elapsed().as_millis() as u64,
                                tokens: merge_usage(s1.usage, s2.usage),
                                cached: s1.cached && s2.cached,
                                escalated: true,
                                validation_failures: total_validation_failures,
                                abstained,
                                sidecar_used,
                            };
                            log_outcome(request.component, &types, &outcome);
                            return Ok(outcome);
                        }
                    }
                }

                let abstained = any_abstained(&s1_answers);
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
                    tokens: s1.usage,
                    cached: s1.cached,
                    escalated: false,
                    validation_failures: total_validation_failures,
                    abstained,
                    sidecar_used,
                };
                log_outcome(request.component, &types, &outcome);
                Ok(outcome)
            }),
        }
        .await?;

        Ok(outcome)
    }
}

fn log_outcome(component: &str, decision_types: &str, outcome: &DecisionOutcome) {
    let model_id = outcome
        .model
        .as_ref()
        .map(|m| {
            format!(
                "{}/{}",
                m.provider_id.0.to_utf8().unwrap_or_default(),
                m.id.to_utf8().unwrap_or_default()
            )
        })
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
        "decision engine settled"
    );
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

fn abstained_map(
    questions: &[TypedQuestion],
    reason: Option<&str>,
) -> BTreeMap<String, ValidatedAnswer> {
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

fn any_abstained(answers: &BTreeMap<String, ValidatedAnswer>) -> bool {
    answers
        .values()
        .any(|answer| matches!(answer.value, TypedAnswer::Abstain { .. }))
}

fn needs_escalation(answers: &BTreeMap<String, ValidatedAnswer>) -> bool {
    for answer in answers.values() {
        match &answer.value {
            TypedAnswer::Abstain { .. } => return true,
            TypedAnswer::Grades(grades) => {
                let mut scores = grades
                    .iter()
                    .map(|grade| grade.confidence.get())
                    .collect::<Vec<_>>();
                scores.sort_by(|a, b| b.total_cmp(a));
                let top = scores.first().copied().unwrap_or(0.0);
                let second = scores.get(1).copied().unwrap_or(0.0);
                if top < CONFIDENCE_ESCALATION_THRESHOLD || !grade_margin_met(top, second) {
                    return true;
                }
            }
            TypedAnswer::GradedOptions(grades) => {
                let mut scores = grades
                    .iter()
                    .map(|grade| grade.confidence)
                    .collect::<Vec<_>>();
                scores.sort_by(|a, b| b.total_cmp(a));
                let top = scores.first().copied().unwrap_or(0.0);
                let second = scores.get(1).copied().unwrap_or(0.0);
                if top < CONFIDENCE_ESCALATION_THRESHOLD || !grade_margin_met(top, second) {
                    return true;
                }
            }
            _ => {
                if answer.confidence.self_reported < CONFIDENCE_ESCALATION_THRESHOLD {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn grade_margin_met(top: f64, second: f64) -> bool {
    top + f64::EPSILON >= second + GRADE_MARGIN_THRESHOLD
}

fn parse_typed_answers(
    questions: &[TypedQuestion],
    output: &JsonValue,
) -> Result<BTreeMap<String, ValidatedAnswer>, Error> {
    let JsonValue::Object(root) = output else {
        return Err(Error::InvalidOutput);
    };
    let Some(JsonValue::Object(response)) = root.get(&"response".into()) else {
        return Err(Error::InvalidOutput);
    };
    let Some(JsonValue::Array(raw_answers)) = response.get(&"answers".into()) else {
        return Err(Error::InvalidOutput);
    };
    let mut by_name: BTreeMap<String, &JsonObject> = BTreeMap::new();
    for item in raw_answers {
        let JsonValue::Object(object) = item else {
            return Err(Error::InvalidOutput);
        };
        let Some(JsonValue::String(name)) = object.get(&"name".into()) else {
            return Err(Error::InvalidOutput);
        };
        let Ok(name) = name.to_utf8() else {
            return Err(Error::InvalidOutput);
        };
        by_name.insert(name, object);
    }

    let mut parsed = BTreeMap::new();
    for question in questions {
        let object = by_name.get(question.name()).ok_or(Error::InvalidOutput)?;
        let Some(JsonValue::String(kind)) = object.get(&"type".into()) else {
            return Err(Error::InvalidOutput);
        };
        let Some(JsonValue::Number(confidence)) = object.get(&"confidence".into()) else {
            return Err(Error::InvalidOutput);
        };
        if !confidence.is_finite() || !(0.0..=1.0).contains(confidence) {
            return Err(Error::InvalidOutput);
        }
        if kind.as_str() == Some("refusal") {
            parsed.insert(
                question.name().to_owned(),
                ValidatedAnswer {
                    value: TypedAnswer::Abstain { reason: None },
                    confidence: Confidence::uncalibrated(0.0),
                },
            );
            continue;
        }
        let validated = match question {
            TypedQuestion::Boolean { .. } => {
                let Some(JsonValue::Bool(value)) = object.get(&"answer".into()) else {
                    return Err(Error::InvalidOutput);
                };
                ValidatedAnswer {
                    value: TypedAnswer::Boolean(*value),
                    confidence: Confidence::uncalibrated(*confidence),
                }
            }
            TypedQuestion::Choice { .. } => {
                let value = object.get(&"choice".into()).ok_or(Error::InvalidOutput)?;
                ValidatedAnswer {
                    value: TypedAnswer::Choice(value.clone()),
                    confidence: Confidence::uncalibrated(*confidence),
                }
            }
            TypedQuestion::GradedChoice { .. } => {
                let Some(JsonValue::Array(grades)) = object.get(&"grades".into()) else {
                    return Err(Error::InvalidOutput);
                };
                let mut guardrail_grades = Vec::with_capacity(grades.len());
                let mut option_grades = Vec::with_capacity(grades.len());
                let mut all_guardrail = true;
                let mut max_conf = 0.0_f64;
                for grade in grades {
                    let JsonValue::Object(item) = grade else {
                        return Err(Error::InvalidOutput);
                    };
                    let choice = item.get(&"choice".into()).ok_or(Error::InvalidOutput)?;
                    let Some(JsonValue::Number(conf)) = item.get(&"confidence".into()) else {
                        return Err(Error::InvalidOutput);
                    };
                    let Some(JsonValue::String(evidence)) = item.get(&"evidence".into()) else {
                        return Err(Error::InvalidOutput);
                    };
                    if !conf.is_finite() || !(0.0..=1.0).contains(conf) {
                        return Err(Error::InvalidOutput);
                    }
                    max_conf = max_conf.max(*conf);
                    if all_guardrail
                        && let Ok(decision_choice) = guardrail::DecisionChoice::decode(choice)
                        && let Ok(conf_val) = guardrail::Confidence::new(*conf)
                    {
                        guardrail_grades.push(guardrail::Grade {
                            choice: decision_choice,
                            confidence: conf_val,
                            evidence: evidence.clone(),
                        });
                    } else {
                        all_guardrail = false;
                    }
                    option_grades.push(OptionGrade {
                        choice: choice.clone(),
                        confidence: *conf,
                        evidence: evidence.clone(),
                    });
                }
                let value = if all_guardrail && !guardrail_grades.is_empty() {
                    TypedAnswer::Grades(guardrail_grades)
                } else {
                    TypedAnswer::GradedOptions(option_grades)
                };
                ValidatedAnswer {
                    value,
                    confidence: Confidence::uncalibrated(max_conf),
                }
            }
            TypedQuestion::MultiSelect { .. } => {
                let Some(JsonValue::Array(values)) = object.get(&"choices".into()) else {
                    return Err(Error::InvalidOutput);
                };
                ValidatedAnswer {
                    value: TypedAnswer::MultiSelect(values.clone()),
                    confidence: Confidence::uncalibrated(*confidence),
                }
            }
            TypedQuestion::ScoreOrdinal { levels, .. } => {
                let Some(JsonValue::Number(score)) = object.get(&"score".into()) else {
                    return Err(Error::InvalidOutput);
                };
                if !score.is_finite()
                    || *score < 0.0
                    || score.fract() != 0.0
                    || (*score as usize) >= levels.len()
                {
                    return Err(Error::InvalidOutput);
                }
                ValidatedAnswer {
                    value: TypedAnswer::ScoreOrdinal(*score as usize),
                    confidence: Confidence::uncalibrated(*confidence),
                }
            }
            TypedQuestion::ScoreNumeric { min, max, .. } => {
                let Some(JsonValue::Number(score)) = object.get(&"score".into()) else {
                    return Err(Error::InvalidOutput);
                };
                if !score.is_finite() || *score < *min || *score > *max {
                    return Err(Error::InvalidOutput);
                }
                ValidatedAnswer {
                    value: TypedAnswer::ScoreNumeric(*score),
                    confidence: Confidence::uncalibrated(*confidence),
                }
            }
            TypedQuestion::Ranking { .. } => {
                let Some(JsonValue::Array(values)) = object.get(&"ranking".into()) else {
                    return Err(Error::InvalidOutput);
                };
                ValidatedAnswer {
                    value: TypedAnswer::Ranking(values.clone()),
                    confidence: Confidence::uncalibrated(*confidence),
                }
            }
            TypedQuestion::Text { .. } => {
                let Some(JsonValue::String(text)) = object.get(&"text".into()) else {
                    return Err(Error::InvalidOutput);
                };
                ValidatedAnswer {
                    value: TypedAnswer::Text(text.clone()),
                    confidence: Confidence::uncalibrated(*confidence),
                }
            }
        };
        parsed.insert(question.name().to_owned(), validated);
    }
    Ok(parsed)
}

fn merge_usage(first: Option<JsonValue>, second: Option<JsonValue>) -> Option<JsonValue> {
    match (first, second) {
        (None, None) => None,
        (Some(one), None) | (None, Some(one)) => Some(one),
        (Some(JsonValue::Object(a)), Some(JsonValue::Object(b))) => {
            let num = |map: &JsonObject, key: &str| match map.get(&key.into()) {
                Some(JsonValue::Number(value)) => *value,
                _ => 0.0,
            };
            let cache = |map: &JsonObject, key: &str| match map.get(&"cache".into()) {
                Some(JsonValue::Object(cache)) => num(cache, key),
                _ => 0.0,
            };
            Some(
                ObjectEncoder::new()
                    .field("input", &(num(&a, "input") + num(&b, "input")))
                    .field("output", &(num(&a, "output") + num(&b, "output")))
                    .field("reasoning", &(num(&a, "reasoning") + num(&b, "reasoning")))
                    .field(
                        "cache",
                        &ObjectEncoder::new()
                            .field("read", &(cache(&a, "read") + cache(&b, "read")))
                            .field("write", &(cache(&a, "write") + cache(&b, "write")))
                            .finish(),
                    )
                    .finish(),
            )
        }
        (Some(first), _) => Some(first),
    }
}

pub async fn workspace_sidecar(workspace: &Path) -> Option<String> {
    if !workspace.is_dir() {
        return None;
    }
    let dir = workspace.to_path_buf();
    let git_dir = dir.clone();
    let git_output = crate::exec::timeout(
        SIDECAR_TIMEOUT,
        crate::exec::spawn_local(async move {
            let mut command = compio::process::Command::new("git");
            command
                .args(["status", "--short", "--branch"])
                .current_dir(&git_dir);
            let _ = command.stdin(std::process::Stdio::null());
            let _ = command.stdout(std::process::Stdio::piped());
            let _ = command.stderr(std::process::Stdio::null());
            command.output().await
        }),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .and_then(Result::ok);

    let raw = if let Some(output) = git_output
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if text.is_empty() {
            "git status: clean".to_owned()
        } else {
            format!("git status:\n{text}")
        }
    } else {
        let mut names = std::fs::read_dir(&dir)
            .ok()?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        let total = names.len();
        names.truncate(30);
        format!("workspace entries ({total}): {}", names.join(", "))
    };

    let redacted = match redact_value(&JsonValue::String(raw.into())) {
        JsonValue::String(value) => value.to_utf8().unwrap_or_default(),
        _ => String::new(),
    };
    if redacted.is_empty() {
        return None;
    }
    if redacted.len() <= SIDECAR_BYTE_LIMIT {
        return Some(redacted);
    }
    let mut end = SIDECAR_BYTE_LIMIT;
    while end > 0 && !redacted.is_char_boundary(end) {
        end -= 1;
    }
    Some(format!("{}\n[truncated]", &redacted[..end]))
}
