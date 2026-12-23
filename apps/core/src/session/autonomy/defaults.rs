use super::state::{DecisionChange, DecisionMode, ExecutionMode};
use ycoding_schema::{JsonObject, JsonValue};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Defaults {
    pub permissions: DecisionMode,
    pub guardrails: DecisionMode,
    pub answers: DecisionMode,
    pub execution: ExecutionMode,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DefaultsChange {
    pub permissions: Option<DecisionMode>,
    pub guardrails: Option<DecisionMode>,
    pub answers: Option<DecisionMode>,
    pub execution: Option<ExecutionMode>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    NoCategory,
}

const CATEGORIES: [&str; 3] = ["permissions", "guardrails", "answers"];

impl Defaults {
    pub fn decode(value: Option<&JsonValue>) -> Self {
        let Some(JsonValue::Object(object)) = value else {
            return Self::default();
        };
        let read = |category: &str| match object.get(&category.into()) {
            Some(JsonValue::String(mode)) => mode
                .as_str()
                .and_then(DecisionMode::parse)
                .unwrap_or_default(),
            _ => DecisionMode::default(),
        };
        Self {
            permissions: read("permissions"),
            guardrails: read("guardrails"),
            answers: read("answers"),
            execution: match object.get(&"execution".into()) {
                Some(JsonValue::String(mode))
                    if mode.as_str() == Some(ExecutionMode::FullAccess.as_str()) =>
                {
                    ExecutionMode::FullAccess
                }
                _ => ExecutionMode::Sandboxed,
            },
        }
    }

    pub fn encode(&self) -> JsonValue {
        let modes = [self.permissions, self.guardrails, self.answers];
        let mut object = JsonObject::new();
        for (category, mode) in CATEGORIES.iter().zip(modes) {
            object.insert((*category).into(), JsonValue::String(mode.as_str().into()));
        }
        if self.execution == ExecutionMode::FullAccess {
            object.insert(
                "execution".into(),
                JsonValue::String(self.execution.as_str().into()),
            );
        }
        JsonValue::Object(object)
    }

    pub fn apply(&self, change: DefaultsChange) -> Result<Self, Refusal> {
        if change.permissions.is_none()
            && change.guardrails.is_none()
            && change.answers.is_none()
            && change.execution.is_none()
        {
            return Err(Refusal::NoCategory);
        }
        Ok(Self {
            permissions: change.permissions.unwrap_or(self.permissions),
            guardrails: change.guardrails.unwrap_or(self.guardrails),
            answers: change.answers.unwrap_or(self.answers),
            execution: change.execution.unwrap_or(self.execution),
        })
    }

    pub fn initial_decisions(&self) -> Option<DecisionChange> {
        let mode = |mode: DecisionMode| (mode != DecisionMode::Manual).then_some(mode);
        DecisionChange::new(
            mode(self.permissions),
            mode(self.guardrails),
            mode(self.answers),
        )
    }
}
