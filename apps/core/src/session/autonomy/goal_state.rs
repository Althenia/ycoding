use ycoding_schema::{
    DecodeError, DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder,
    ObjectEncoder,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GoalPhase {
    Active,
    Waiting,
    Rework,
    Stalled,
}

impl GoalPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Waiting => "waiting",
            Self::Rework => "rework",
            Self::Stalled => "stalled",
        }
    }
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "waiting" => Some(Self::Waiting),
            "rework" => Some(Self::Rework),
            "stalled" => Some(Self::Stalled),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GoalWait {
    Child,
    Shell,
    Review,
}

impl GoalWait {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Child => "child",
            Self::Shell => "shell",
            Self::Review => "review",
        }
    }
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "child" => Some(Self::Child),
            "shell" => Some(Self::Shell),
            "review" => Some(Self::Review),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GoalRework {
    pub unit: LosslessString,
    pub reason: LosslessString,
}

impl DomainEncode for GoalRework {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("unit", &self.unit)
            .field("reason", &self.reason)
            .finish()
    }
}
impl DomainDecode for GoalRework {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        let object = ObjectDecoder::new(value, path)?;
        Ok(Self {
            unit: object.field("unit")?,
            reason: object.field("reason")?,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FailureCause {
    pub fingerprint: LosslessString,
    pub class: LosslessString,
    pub unit: LosslessString,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GoalFailure {
    pub fingerprint: LosslessString,
    pub class: LosslessString,
    pub unit: LosslessString,
    pub count: u64,
    pub recovering: bool,
}

impl DomainEncode for GoalFailure {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("fingerprint", &self.fingerprint)
            .field("class", &self.class)
            .field("unit", &self.unit)
            .field("count", &(self.count as f64))
            .field("recovering", &self.recovering)
            .finish()
    }
}
impl DomainDecode for GoalFailure {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        let object = ObjectDecoder::new(value, path)?;
        Ok(Self {
            fingerprint: object.field("fingerprint")?,
            class: object.field("class")?,
            unit: object.field("unit")?,
            count: positive_count(&object, path)?,
            recovering: object.field("recovering")?,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecoverySeen {
    pub fingerprint: LosslessString,
    pub count: u64,
}
impl DomainEncode for RecoverySeen {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("fingerprint", &self.fingerprint)
            .field("count", &(self.count as f64))
            .finish()
    }
}
impl DomainDecode for RecoverySeen {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        let object = ObjectDecoder::new(value, path)?;
        Ok(Self {
            fingerprint: object.field("fingerprint")?,
            count: positive_count(&object, path)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GoalRecovery {
    pub condition: LosslessString,
    pub seen: Vec<RecoverySeen>,
}
impl DomainEncode for GoalRecovery {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("condition", &self.condition)
            .field("seen", &self.seen)
            .finish()
    }
}
impl DomainDecode for GoalRecovery {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        let object = ObjectDecoder::new(value, path)?;
        Ok(Self {
            condition: object.field("condition")?,
            seen: object.field("seen")?,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InterventionKind {
    Continue,
    Verify,
    ChallengeAssumption,
    ChangeStrategy,
    Realign,
    Correct,
    Reconcile,
    Wait,
}

impl InterventionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Continue => "continue",
            Self::Verify => "verify",
            Self::ChallengeAssumption => "challenge_assumption",
            Self::ChangeStrategy => "change_strategy",
            Self::Realign => "realign",
            Self::Correct => "correct",
            Self::Reconcile => "reconcile",
            Self::Wait => "wait",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        match normalized.as_str() {
            "continue" | "steer" => Some(Self::Continue),
            "verify" => Some(Self::Verify),
            "challenge_assumption" => Some(Self::ChallengeAssumption),
            "change_strategy" => Some(Self::ChangeStrategy),
            "realign" => Some(Self::Realign),
            "correct" => Some(Self::Correct),
            "reconcile" => Some(Self::Reconcile),
            "wait" | "waiting" => Some(Self::Wait),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Continue => "Goal · steer",
            Self::Verify => "Goal · Verify",
            Self::ChallengeAssumption => "Goal · Challenge assumption",
            Self::ChangeStrategy => "Goal · Change strategy",
            Self::Realign => "Goal · Realign",
            Self::Correct => "Goal · Correct",
            Self::Reconcile => "Goal · Reconcile",
            Self::Wait => "Goal · Waiting",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GoalSupervision {
    pub last_kind: Option<InterventionKind>,
    pub last_focus: Option<LosslessString>,
    pub last_directive: Option<LosslessString>,
    pub last_condition: Option<LosslessString>,
    pub repeat_count: u64,
    pub suppressed_condition: Option<LosslessString>,
    pub suppressed_reason: Option<LosslessString>,
}

impl GoalSupervision {
    pub fn bound_text(text: &str, max_units: usize) -> LosslessString {
        let trimmed = text.trim();
        let bounded: Vec<u16> = trimmed.encode_utf16().take(max_units).collect();
        LosslessString::from(String::from_utf16_lossy(&bounded))
    }

    pub fn cleared_suppression(&self) -> Self {
        Self {
            suppressed_condition: None,
            suppressed_reason: None,
            ..self.clone()
        }
    }
}

impl DomainEncode for GoalSupervision {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .optional(
                "lastKind",
                &self
                    .last_kind
                    .map(|kind| LosslessString::from(kind.as_str())),
            )
            .optional("lastFocus", &self.last_focus)
            .optional("lastDirective", &self.last_directive)
            .optional("lastCondition", &self.last_condition)
            .field("repeatCount", &(self.repeat_count as f64))
            .optional("suppressedCondition", &self.suppressed_condition)
            .optional("suppressedReason", &self.suppressed_reason)
            .finish()
    }
}

impl DomainDecode for GoalSupervision {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        let object = ObjectDecoder::new(value, path)?;
        let last_kind = match object.optional::<LosslessString>("lastKind")? {
            None => None,
            Some(kind) => Some(kind.as_str().and_then(InterventionKind::parse).ok_or_else(
                || {
                    path.key("lastKind")
                        .error(ycoding_schema::DecodeErrorKind::Expected(
                            "known intervention kind",
                        ))
                },
            )?),
        };
        let repeat_count = match object.optional::<f64>("repeatCount")? {
            None => 0,
            Some(count) => non_negative_count(count, path, "repeatCount")?,
        };
        Ok(Self {
            last_kind,
            last_focus: object.optional("lastFocus")?,
            last_directive: object.optional("lastDirective")?,
            last_condition: object.optional("lastCondition")?,
            repeat_count,
            suppressed_condition: object.optional("suppressedCondition")?,
            suppressed_reason: object.optional("suppressedReason")?,
        })
    }
}

fn non_negative_count(count: f64, path: &JsonPath, key: &str) -> Result<u64, DecodeError> {
    if !count.is_finite() || count.fract() != 0.0 || !(0.0..=9007199254740991.0).contains(&count) {
        return Err(path
            .key(key)
            .error(ycoding_schema::DecodeErrorKind::NumberRange {
                minimum: 0.0,
                maximum: 9007199254740991.0,
                integer: true,
            }));
    }
    Ok(count as u64)
}

fn positive_count(object: &ObjectDecoder<'_>, path: &JsonPath) -> Result<u64, DecodeError> {
    let count: f64 = object.field("count")?;
    if !count.is_finite() || count.fract() != 0.0 || !(1.0..=9007199254740991.0).contains(&count) {
        return Err(path
            .key("count")
            .error(ycoding_schema::DecodeErrorKind::NumberRange {
                minimum: 1.0,
                maximum: 9007199254740991.0,
                integer: true,
            }));
    }
    Ok(count as u64)
}
