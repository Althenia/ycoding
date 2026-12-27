use super::Error;
use ycoding_schema::{DomainDecode, JsonObject, JsonValue, LosslessString, ObjectEncoder, domain};

pub const BYTE_LIMIT: usize = 1_048_576;
pub const KINDS: [&str; 6] = [
    "predicate",
    "choice",
    "multiselect",
    "score",
    "ranking",
    "text",
];
pub const TEXT_LIMIT: usize = 8192;
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Predicate,
    Choice(Vec<JsonValue>),
    Grade(Vec<JsonValue>),
    MultiSelect {
        choices: Vec<JsonValue>,
        min: usize,
        max: usize,
    },
    Ranking {
        choices: Vec<JsonValue>,
        top_k: Option<usize>,
    },
    Score(usize),
    NumericScore {
        min: f64,
        max: f64,
    },
    Text(usize),
}
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub name: LosslessString,
    pub kind: Kind,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub value: JsonValue,
    pub questions: Vec<Question>,
}
impl Request {
    pub fn decode(value: &JsonValue) -> Result<Self, Error> {
        let input = object(value, &["state", "questions"])?;
        domain::Json::decode(field(input, "state")?).map_err(|_| Error::InvalidRequest)?;
        let JsonValue::Array(questions) = field(input, "questions")? else {
            return Err(Error::InvalidRequest);
        };
        if !(1..=32).contains(&questions.len()) {
            return Err(Error::InvalidRequest);
        }
        let mut names = std::collections::BTreeSet::new();
        let questions = questions
            .iter()
            .map(|question| {
                let JsonValue::Object(question) = question else {
                    return Err(Error::InvalidRequest);
                };
                let name = text(field(question, "name")?, 64)?;
                text(field(question, "instructions")?, 8192)?;
                if !names.insert(name.clone()) {
                    return Err(Error::InvalidRequest);
                }
                let kind = match field(question, "type")? {
                    JsonValue::String(kind) if kind.as_str() == Some("predicate") => {
                        declared(question, &["type", "name", "instructions"])?;
                        Kind::Predicate
                    }
                    JsonValue::String(kind) if kind.as_str() == Some("choice") => {
                        declared(
                            question,
                            &["type", "name", "instructions", "grade", "choices"],
                        )?;
                        let graded = match question.get(&"grade".into()) {
                            None | Some(JsonValue::Bool(false)) => false,
                            Some(JsonValue::Bool(true)) => true,
                            Some(_) => return Err(Error::InvalidRequest),
                        };
                        let values = decode_choices(field(question, "choices")?, 1, 255)?;
                        if graded {
                            Kind::Grade(values)
                        } else {
                            Kind::Choice(values)
                        }
                    }
                    JsonValue::String(kind) if kind.as_str() == Some("multiselect") => {
                        declared(
                            question,
                            &[
                                "type",
                                "name",
                                "instructions",
                                "choices",
                                "minItems",
                                "maxItems",
                            ],
                        )?;
                        let values = decode_choices(field(question, "choices")?, 1, 255)?;
                        let min = match question.get(&"minItems".into()) {
                            None => 0,
                            Some(JsonValue::Number(value))
                                if value.is_finite()
                                    && value.fract() == 0.0
                                    && *value >= 0.0
                                    && (*value as usize) <= values.len() =>
                            {
                                *value as usize
                            }
                            Some(_) => return Err(Error::InvalidRequest),
                        };
                        let max = match question.get(&"maxItems".into()) {
                            None => values.len(),
                            Some(JsonValue::Number(value))
                                if value.is_finite()
                                    && value.fract() == 0.0
                                    && *value >= min as f64
                                    && (*value as usize) <= values.len() =>
                            {
                                *value as usize
                            }
                            Some(_) => return Err(Error::InvalidRequest),
                        };
                        Kind::MultiSelect {
                            choices: values,
                            min,
                            max,
                        }
                    }
                    JsonValue::String(kind) if kind.as_str() == Some("ranking") => {
                        declared(
                            question,
                            &["type", "name", "instructions", "choices", "topK"],
                        )?;
                        let values = decode_choices(field(question, "choices")?, 2, 64)?;
                        let top_k = match question.get(&"topK".into()) {
                            None => None,
                            Some(JsonValue::Number(value))
                                if value.is_finite()
                                    && value.fract() == 0.0
                                    && *value >= 1.0
                                    && (*value as usize) <= values.len() =>
                            {
                                Some(*value as usize)
                            }
                            Some(_) => return Err(Error::InvalidRequest),
                        };
                        Kind::Ranking {
                            choices: values,
                            top_k,
                        }
                    }
                    JsonValue::String(kind) if kind.as_str() == Some("score") => {
                        if question.get(&"levels".into()).is_some() {
                            declared(question, &["type", "name", "instructions", "levels"])?;
                            let JsonValue::Array(levels) = field(question, "levels")? else {
                                return Err(Error::InvalidRequest);
                            };
                            if !(2..=10).contains(&levels.len()) {
                                return Err(Error::InvalidRequest);
                            }
                            for level in levels {
                                let level = object(level, &["label", "description"])?;
                                text(field(level, "label")?, 8192)?;
                                if let Some(description) = level.get(&"description".into()) {
                                    text(description, 8192)?;
                                }
                            }
                            Kind::Score(levels.len())
                        } else {
                            declared(question, &["type", "name", "instructions", "min", "max"])?;
                            let (JsonValue::Number(min), JsonValue::Number(max)) =
                                (field(question, "min")?, field(question, "max")?)
                            else {
                                return Err(Error::InvalidRequest);
                            };
                            if !min.is_finite() || !max.is_finite() || *max <= *min {
                                return Err(Error::InvalidRequest);
                            }
                            Kind::NumericScore {
                                min: *min,
                                max: *max,
                            }
                        }
                    }
                    JsonValue::String(kind) if kind.as_str() == Some("text") => {
                        declared(question, &["type", "name", "instructions", "maxLength"])?;
                        match question.get(&"maxLength".into()) {
                            None => Kind::Text(TEXT_LIMIT),
                            Some(JsonValue::Number(limit))
                                if limit.fract() == 0.0
                                    && (1.0..=TEXT_LIMIT as f64).contains(limit) =>
                            {
                                Kind::Text(*limit as usize)
                            }
                            Some(_) => return Err(Error::InvalidRequest),
                        }
                    }
                    _ => return Err(Error::InvalidRequest),
                };
                Ok(Question { name, kind })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            value: value.clone(),
            questions,
        })
    }
    pub fn template(&self) -> String {
        ycoding_schema::stringify_json(
            &ObjectEncoder::new()
                .field(
                    "decisions",
                    &ObjectEncoder::new()
                        .field("version", &1.0)
                        .field(
                            "answers",
                            &self
                                .questions
                                .iter()
                                .map(|question| {
                                    ObjectEncoder::new()
                                        .field("name", &question.name)
                                        .field("type", "refusal")
                                        .field("answer", &JsonValue::Null)
                                        .field("choice", &JsonValue::Null)
                                        .field("score", &JsonValue::Null)
                                        .field("text", &JsonValue::Null)
                                        .field("confidence", &0.0)
                                        .finish()
                                })
                                .collect::<Vec<_>>(),
                        )
                        .finish(),
                )
                .finish(),
        )
    }
    pub fn response_schema(&self) -> JsonValue {
        object_schema([(
            "decisions",
            object_schema([
                (
                    "version",
                    enum_schema(Some("integer"), vec![JsonValue::Number(1.0)]),
                ),
                (
                    "answers",
                    ObjectEncoder::new()
                        .field("type", "array")
                        .field("minItems", &1.0)
                        .field(
                            "items",
                            &ObjectEncoder::new()
                                .field(
                                    "anyOf",
                                    &self
                                        .questions
                                        .iter()
                                        .flat_map(|question| {
                                            [question.schema(false), question.schema(true)]
                                        })
                                        .collect::<Vec<_>>(),
                                )
                                .finish(),
                        )
                        .finish(),
                ),
            ]),
        )])
    }
    pub fn parse(&self, document_text: &str) -> Result<Vec<JsonValue>, Error> {
        Ok(self
            .read(document_text)?
            .iter()
            .map(Answer::encode)
            .collect())
    }
    pub fn read(&self, document_text: &str) -> Result<Vec<Answer>, Violation> {
        let invalid = |code, expected: &str| Violation::new("$", code, expected);
        if document_text.len() > BYTE_LIMIT {
            return Err(invalid(Code::TooLarge, "at most 1 MiB"));
        }
        let document = ycoding_schema::parse_json(document_text).map_err(|_| {
            invalid(
                Code::NotJson,
                "exactly one JSON document without prose or fences",
            )
        })?;
        let root = output_object(&document, "$", &["decisions"], &["decisions"])?;
        let decisions = output_object(
            present(root, "decisions"),
            "decisions",
            &["version", "answers"],
            &["version", "answers"],
        )?;
        if decisions.get(&"version".into()) != Some(&JsonValue::Number(1.0)) {
            return Err(Violation::new("decisions.version", Code::OutOfRange, "1"));
        }
        self.answers(present(decisions, "answers"))
    }
    pub fn answers(&self, value: &JsonValue) -> Result<Vec<Answer>, Violation> {
        let root = "decisions.answers";
        let JsonValue::Array(answers) = value else {
            return Err(Violation::new(root, Code::WrongType, "an array"));
        };
        let mut settled = self.questions.iter().map(|_| None).collect::<Vec<_>>();
        for (index, answer) in answers.iter().enumerate() {
            let path = format!("{root}[{index}]");
            let JsonValue::Object(object) = answer else {
                return Err(Violation::new(path, Code::WrongType, "an object"));
            };
            let named = object.get(&"name".into());
            let Some(position) = self.questions.iter().position(
                |question| matches!(named, Some(JsonValue::String(name)) if *name == question.name),
            ) else {
                return Err(Violation::new(
                    format!("{path}.name"),
                    Code::UnknownQuestion,
                    options(
                        self.questions
                            .iter()
                            .map(|question| JsonValue::String(question.name.clone())),
                    ),
                ));
            };
            if settled[position].is_some() {
                return Err(Violation::new(
                    format!("{path}.name"),
                    Code::DuplicateAnswer,
                    "exactly one answer for each question",
                ));
            }
            settled[position] = Some(self.questions[position].read(answer, &path)?);
        }
        settled
            .into_iter()
            .zip(&self.questions)
            .map(|(answer, question)| {
                answer.ok_or_else(|| {
                    Violation::new(
                        root,
                        Code::MissingAnswer,
                        format!(
                            "an answer named {}",
                            ycoding_schema::stringify_json(&JsonValue::String(
                                question.name.clone()
                            ))
                        ),
                    )
                })
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Code {
    NotJson,
    TooLarge,
    UnknownField,
    MissingField,
    WrongType,
    WrongKind,
    UnknownQuestion,
    DuplicateAnswer,
    MissingAnswer,
    UnknownOption,
    DuplicateOption,
    WrongCount,
    OutOfRange,
    Contradiction,
}
impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotJson => "not-json",
            Self::TooLarge => "too-large",
            Self::UnknownField => "unknown-field",
            Self::MissingField => "missing-field",
            Self::WrongType => "wrong-type",
            Self::WrongKind => "wrong-kind",
            Self::UnknownQuestion => "unknown-question",
            Self::DuplicateAnswer => "duplicate-answer",
            Self::MissingAnswer => "missing-answer",
            Self::UnknownOption => "unknown-option",
            Self::DuplicateOption => "duplicate-option",
            Self::WrongCount => "wrong-count",
            Self::OutOfRange => "out-of-range",
            Self::Contradiction => "contradiction",
        }
    }
}

const EXPECTED_LIMIT: usize = 1_024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Violation {
    pub path: String,
    pub code: Code,
    pub expected: String,
}
impl Violation {
    fn new(path: impl Into<String>, code: Code, expected: impl Into<String>) -> Self {
        let mut expected = expected.into();
        if expected.len() > EXPECTED_LIMIT {
            let end = (0..=EXPECTED_LIMIT)
                .rev()
                .find(|end| expected.is_char_boundary(*end))
                .unwrap_or(0);
            expected.truncate(end);
            expected.push_str(" ... as listed in the schema");
        }
        Self {
            path: path.into(),
            code,
            expected,
        }
    }
}
impl From<Violation> for Error {
    fn from(_: Violation) -> Self {
        Self::InvalidOutput
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Grade {
    pub choice: JsonValue,
    pub confidence: f64,
    pub evidence: LosslessString,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Predicate(bool),
    Choice(JsonValue),
    Grades(Vec<Grade>),
    MultiSelect(Vec<JsonValue>),
    Score(usize),
    NumericScore(f64),
    Ranking(Vec<JsonValue>),
    Text(LosslessString),
    Refusal,
}
impl Value {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Predicate(_) => "predicate",
            Self::Choice(_) | Self::Grades(_) => "choice",
            Self::MultiSelect(_) => "multiselect",
            Self::Score(_) | Self::NumericScore(_) => "score",
            Self::Ranking(_) => "ranking",
            Self::Text(_) => "text",
            Self::Refusal => "refusal",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub name: LosslessString,
    pub value: Value,
    pub confidence: f64,
}
impl Answer {
    pub fn encode(&self) -> JsonValue {
        let null = JsonValue::Null;
        let answer = match &self.value {
            Value::Predicate(value) => JsonValue::Bool(*value),
            _ => null.clone(),
        };
        let choice = match &self.value {
            Value::Choice(value) => value.clone(),
            _ => null.clone(),
        };
        let score = match &self.value {
            Value::Score(value) => JsonValue::Number(*value as f64),
            Value::NumericScore(value) => JsonValue::Number(*value),
            _ => null,
        };
        let object = ObjectEncoder::new()
            .field("name", &self.name)
            .field("type", self.value.kind())
            .field("answer", &answer)
            .field("choice", &choice)
            .field("score", &score)
            .field("confidence", &self.confidence);
        match &self.value {
            Value::Grades(grades) => object.field(
                "grades",
                &grades
                    .iter()
                    .map(|grade| {
                        ObjectEncoder::new()
                            .field("choice", &grade.choice)
                            .field("confidence", &grade.confidence)
                            .field("evidence", &grade.evidence)
                            .finish()
                    })
                    .collect::<Vec<_>>(),
            ),
            Value::MultiSelect(values) => object.field("choices", values),
            Value::Ranking(values) => object.field("ranking", values),
            Value::Text(value) => object.field("text", value),
            _ => object,
        }
        .finish()
    }
}
impl Question {
    fn schema(&self, refusal: bool) -> JsonValue {
        let kind = if refusal {
            "refusal"
        } else {
            match &self.kind {
                Kind::Predicate => "predicate",
                Kind::Choice(_) | Kind::Grade(_) => "choice",
                Kind::MultiSelect { .. } => "multiselect",
                Kind::Ranking { .. } => "ranking",
                Kind::Score(_) | Kind::NumericScore { .. } => "score",
                Kind::Text(_) => "text",
            }
        };
        let mut fields = vec![
            (
                "name",
                enum_schema(Some("string"), vec![JsonValue::String(self.name.clone())]),
            ),
            (
                "type",
                enum_schema(Some("string"), vec![JsonValue::String(kind.into())]),
            ),
            (
                "answer",
                type_schema(if !refusal && matches!(self.kind, Kind::Predicate) {
                    "boolean"
                } else {
                    "null"
                }),
            ),
            (
                "choice",
                match &self.kind {
                    Kind::Choice(choices) if !refusal => enum_schema(None, choices.clone()),
                    _ => type_schema("null"),
                },
            ),
            (
                "score",
                match &self.kind {
                    Kind::Score(_) if !refusal => type_schema("integer"),
                    Kind::NumericScore { .. } if !refusal => type_schema("number"),
                    _ => type_schema("null"),
                },
            ),
            (
                "text",
                type_schema(if !refusal && matches!(self.kind, Kind::Text(_)) {
                    "string"
                } else {
                    "null"
                }),
            ),
            (
                "confidence",
                if refusal || matches!(self.kind, Kind::Grade(_)) {
                    enum_schema(Some("number"), vec![JsonValue::Number(0.0)])
                } else {
                    type_schema("number")
                },
            ),
        ];
        if !refusal {
            match &self.kind {
                Kind::Grade(choices) => {
                    fields.push((
                        "grades",
                        ObjectEncoder::new()
                            .field("type", "array")
                            .field("minItems", &1.0)
                            .field(
                                "items",
                                &object_schema([
                                    ("choice", enum_schema(None, choices.clone())),
                                    ("confidence", type_schema("number")),
                                    ("evidence", type_schema("string")),
                                ]),
                            )
                            .finish(),
                    ));
                }
                Kind::MultiSelect { choices, min, max } => {
                    fields.push((
                        "choices",
                        ObjectEncoder::new()
                            .field("type", "array")
                            .field("minItems", &(*min as f64))
                            .field("maxItems", &(*max as f64))
                            .field("items", &enum_schema(None, choices.clone()))
                            .finish(),
                    ));
                }
                Kind::Ranking { choices, top_k } => {
                    let expected = top_k.unwrap_or(choices.len()) as f64;
                    fields.push((
                        "ranking",
                        ObjectEncoder::new()
                            .field("type", "array")
                            .field("minItems", &expected)
                            .field("maxItems", &expected)
                            .field("items", &enum_schema(None, choices.clone()))
                            .finish(),
                    ));
                }
                _ => {}
            }
        }
        object_schema(fields)
    }
    fn read(&self, value: &JsonValue, path: &str) -> Result<Answer, Violation> {
        const BASE: [&str; 6] = ["name", "type", "answer", "choice", "score", "confidence"];
        const VALUES: [&str; 7] = [
            "answer", "choice", "score", "text", "grades", "choices", "ranking",
        ];
        let object = output_object(
            value,
            path,
            &[
                "name",
                "type",
                "answer",
                "choice",
                "score",
                "confidence",
                "text",
                "grades",
                "choices",
                "ranking",
            ],
            &BASE,
        )?;
        let at = |key: &str| format!("{path}.{key}");
        let expected_kind = match &self.kind {
            Kind::Predicate => "predicate",
            Kind::Choice(_) | Kind::Grade(_) => "choice",
            Kind::MultiSelect { .. } => "multiselect",
            Kind::Ranking { .. } => "ranking",
            Kind::Score(_) | Kind::NumericScore { .. } => "score",
            Kind::Text(_) => "text",
        };
        let refusal = match present(object, "type") {
            JsonValue::String(kind) if kind.as_str() == Some("refusal") => true,
            JsonValue::String(kind) if kind.as_str() == Some(expected_kind) => false,
            _ => {
                return Err(Violation::new(
                    at("type"),
                    Code::WrongKind,
                    format!("\"{expected_kind}\" or \"refusal\""),
                ));
            }
        };
        let used = match &self.kind {
            _ if refusal => "",
            Kind::Predicate => "answer",
            Kind::Choice(_) => "choice",
            Kind::Grade(_) => "grades",
            Kind::MultiSelect { .. } => "choices",
            Kind::Ranking { .. } => "ranking",
            Kind::Score(_) | Kind::NumericScore { .. } => "score",
            Kind::Text(_) => "text",
        };
        for key in VALUES.into_iter().filter(|key| *key != used) {
            let present = object.get(&key.into());
            let nullable = BASE.contains(&key) || key == "text";
            if present.is_some_and(|value| !nullable || *value != JsonValue::Null) {
                return Err(Violation::new(
                    at(key),
                    Code::Contradiction,
                    if nullable {
                        "null"
                    } else {
                        "the field to be absent"
                    },
                ));
            }
        }
        let confidence = unit(present(object, "confidence"), || at("confidence"))?;
        if (refusal || matches!(self.kind, Kind::Grade(_))) && confidence != 0.0 {
            return Err(Violation::new(at("confidence"), Code::Contradiction, "0"));
        }
        let value = if refusal {
            Value::Refusal
        } else {
            let value = object.get(&used.into()).ok_or_else(|| {
                Violation::new(at(used), Code::MissingField, format!("the {used} field"))
            })?;
            let wrong = |expected: &str| Violation::new(at(used), Code::WrongType, expected);
            match &self.kind {
                Kind::Predicate => match value {
                    JsonValue::Bool(value) => Value::Predicate(*value),
                    _ => return Err(wrong("true or false")),
                },
                Kind::Choice(choices) => {
                    if !choices.contains(value) {
                        return Err(Violation::new(
                            at(used),
                            Code::UnknownOption,
                            options(choices.iter().cloned()),
                        ));
                    }
                    Value::Choice(value.clone())
                }
                Kind::Grade(choices) => Value::Grades(graded(value, choices, &at(used))?),
                Kind::MultiSelect { choices, min, max } => {
                    Value::MultiSelect(unique_subset(value, choices, *min, *max, &at(used))?)
                }
                Kind::Ranking { choices, top_k } => {
                    let count = top_k.unwrap_or(choices.len());
                    Value::Ranking(unique_subset(value, choices, count, count, &at(used))?)
                }
                Kind::Score(levels) => {
                    let JsonValue::Number(score) = value else {
                        return Err(wrong("an integer"));
                    };
                    if score.fract() != 0.0 || !(0.0..*levels as f64).contains(score) {
                        return Err(Violation::new(
                            at(used),
                            Code::OutOfRange,
                            format!("an integer from 0 to {}", levels - 1),
                        ));
                    }
                    Value::Score(*score as usize)
                }
                Kind::NumericScore { min, max } => {
                    let JsonValue::Number(score) = value else {
                        return Err(wrong("a number"));
                    };
                    if !(*min..=*max).contains(score) {
                        return Err(Violation::new(
                            at(used),
                            Code::OutOfRange,
                            format!("a number from {min} to {max}"),
                        ));
                    }
                    Value::NumericScore(*score)
                }
                Kind::Text(limit) => {
                    let JsonValue::String(text) = value else {
                        return Err(wrong("a string"));
                    };
                    if !nonblank(text, *limit) {
                        return Err(Violation::new(
                            at(used),
                            Code::OutOfRange,
                            format!("nonblank text of at most {limit} characters"),
                        ));
                    }
                    Value::Text(text.clone())
                }
            }
        };
        Ok(Answer {
            name: self.name.clone(),
            value,
            confidence,
        })
    }
}

fn bounded(kind: &str, bounds: &[(&str, f64)]) -> JsonValue {
    bounds
        .iter()
        .fold(
            ObjectEncoder::new().field("type", kind),
            |object, (name, value)| object.field(name, value),
        )
        .finish()
}
fn nonblank_schema(max: Option<usize>) -> JsonValue {
    let object = ObjectEncoder::new()
        .field("type", "string")
        .field("pattern", "\\S");
    match max {
        Some(max) => object.field("maxLength", &(max as f64)),
        None => object,
    }
    .finish()
}
fn option_schema() -> JsonValue {
    ObjectEncoder::new()
        .field(
            "anyOf",
            &vec![nonblank_schema(None), type_schema("boolean")],
        )
        .finish()
}
fn list_schema(items: JsonValue, min: usize, max: usize) -> JsonValue {
    ObjectEncoder::new()
        .field("type", "array")
        .field("items", &items)
        .field("minItems", &(min as f64))
        .field("maxItems", &(max as f64))
        .finish()
}
fn closed_schema(required: Vec<(&str, JsonValue)>, optional: Vec<(&str, JsonValue)>) -> JsonValue {
    let names = required
        .iter()
        .map(|(name, _)| LosslessString::from(*name))
        .collect::<Vec<_>>();
    ObjectEncoder::new()
        .field("type", "object")
        .field(
            "properties",
            &required
                .into_iter()
                .chain(optional)
                .fold(ObjectEncoder::new(), |object, (name, schema)| {
                    object.field(name, &schema)
                })
                .finish(),
        )
        .field("required", &names)
        .field("additionalProperties", &false)
        .finish()
}
fn literal(value: &str) -> JsonValue {
    enum_schema(Some("string"), vec![JsonValue::String(value.into())])
}
pub fn input_schema() -> JsonValue {
    let named = |kind: &str, extra: Vec<(&'static str, JsonValue)>| {
        let mut fields = vec![
            ("type", literal(kind)),
            (
                "name",
                bounded("string", &[("minLength", 1.0), ("maxLength", 64.0)]),
            ),
            (
                "instructions",
                bounded("string", &[("minLength", 1.0), ("maxLength", 8192.0)]),
            ),
        ];
        fields.extend(extra);
        fields
    };
    let prose = || bounded("string", &[("minLength", 1.0), ("maxLength", 8192.0)]);
    let choices = |min, max| {
        (
            "choices",
            list_schema(
                closed_schema(
                    vec![("value", option_schema())],
                    vec![("description", prose())],
                ),
                min,
                max,
            ),
        )
    };
    let levels = list_schema(
        closed_schema(vec![("label", prose())], vec![("description", prose())]),
        2,
        10,
    );
    let questions = vec![
        closed_schema(named("predicate", vec![]), vec![]),
        closed_schema(
            named("choice", vec![choices(1, 255)]),
            vec![("grade", type_schema("boolean"))],
        ),
        closed_schema(
            named("multiselect", vec![choices(1, 255)]),
            vec![
                (
                    "minItems",
                    bounded("integer", &[("minimum", 0.0), ("maximum", 255.0)]),
                ),
                (
                    "maxItems",
                    bounded("integer", &[("minimum", 0.0), ("maximum", 255.0)]),
                ),
            ],
        ),
        closed_schema(
            named("ranking", vec![choices(2, 64)]),
            vec![(
                "topK",
                bounded("integer", &[("minimum", 1.0), ("maximum", 64.0)]),
            )],
        ),
        closed_schema(named("score", vec![("levels", levels)]), vec![]),
        closed_schema(
            named(
                "score",
                vec![
                    ("min", type_schema("number")),
                    ("max", type_schema("number")),
                ],
            ),
            vec![],
        ),
        closed_schema(
            named("text", vec![]),
            vec![(
                "maxLength",
                bounded(
                    "integer",
                    &[("minimum", 1.0), ("maximum", TEXT_LIMIT as f64)],
                ),
            )],
        ),
    ];
    closed_schema(
        vec![
            ("provider", literal("agent")),
            (
                "request",
                closed_schema(
                    vec![
                        ("state", ObjectEncoder::new().finish()),
                        (
                            "questions",
                            list_schema(
                                ObjectEncoder::new().field("anyOf", &questions).finish(),
                                1,
                                32,
                            ),
                        ),
                    ],
                    vec![],
                ),
            ),
        ],
        vec![],
    )
}
pub fn output_schema() -> JsonValue {
    let null = || type_schema("null");
    let unit = || bounded("number", &[("minimum", 0.0), ("maximum", 1.0)]);
    let zero = || enum_schema(Some("number"), vec![JsonValue::Number(0.0)]);
    let answer = |kind: &str, used: Option<(&'static str, JsonValue)>, confidence: JsonValue| {
        let base = |key: &str| match &used {
            Some((name, schema)) if *name == key => schema.clone(),
            _ => null(),
        };
        let mut fields = vec![
            (
                "name",
                bounded("string", &[("minLength", 1.0), ("maxLength", 64.0)]),
            ),
            ("type", literal(kind)),
            ("answer", base("answer")),
            ("choice", base("choice")),
            ("score", base("score")),
            ("confidence", confidence),
        ];
        if let Some((name, schema)) = used
            && !["answer", "choice", "score"].contains(&name)
        {
            fields.push((name, schema));
        }
        closed_schema(fields, vec![])
    };
    let grade = closed_schema(
        vec![
            ("choice", option_schema()),
            ("confidence", unit()),
            ("evidence", nonblank_schema(Some(500))),
        ],
        vec![],
    );
    let answers = vec![
        answer(
            "predicate",
            Some(("answer", type_schema("boolean"))),
            unit(),
        ),
        answer("choice", Some(("choice", option_schema())), unit()),
        answer(
            "choice",
            Some(("grades", list_schema(grade, 1, 255))),
            zero(),
        ),
        answer(
            "multiselect",
            Some(("choices", list_schema(option_schema(), 0, 255))),
            unit(),
        ),
        answer("score", Some(("score", type_schema("number"))), unit()),
        answer(
            "ranking",
            Some(("ranking", list_schema(option_schema(), 1, 64))),
            unit(),
        ),
        answer(
            "text",
            Some(("text", nonblank_schema(Some(TEXT_LIMIT)))),
            unit(),
        ),
        answer("refusal", None, zero()),
    ];
    let number = || {
        bounded(
            "integer",
            &[("minimum", 0.0), ("maximum", 9_007_199_254_740_991.0)],
        )
    };
    let string = || type_schema("string");
    let usage = closed_schema(
        vec![(
            "cache",
            closed_schema(vec![], vec![("read", number()), ("write", number())]),
        )],
        vec![
            ("input", number()),
            ("output", number()),
            ("reasoning", number()),
        ],
    );
    let model = closed_schema(
        vec![("id", string()), ("providerID", string())],
        vec![("variant", string()), ("profile", string())],
    );
    closed_schema(
        vec![
            ("provider", literal("agent")),
            (
                "response",
                closed_schema(
                    vec![
                        ("model", model),
                        ("semantics", literal("model-estimate")),
                        (
                            "version",
                            enum_schema(Some("number"), vec![JsonValue::Number(1.0)]),
                        ),
                        (
                            "answers",
                            list_schema(
                                ObjectEncoder::new().field("anyOf", &answers).finish(),
                                1,
                                32,
                            ),
                        ),
                    ],
                    vec![("usage", usage), ("usageComplete", type_schema("boolean"))],
                ),
            ),
        ],
        vec![],
    )
}
fn type_schema(kind: &str) -> JsonValue {
    ObjectEncoder::new().field("type", kind).finish()
}
fn enum_schema(kind: Option<&str>, values: Vec<JsonValue>) -> JsonValue {
    let fields = ObjectEncoder::new();
    let fields = if let Some(kind) = kind {
        fields.field("type", kind)
    } else if values
        .iter()
        .all(|value| matches!(value, JsonValue::String(_)))
    {
        fields.field("type", "string")
    } else if values
        .iter()
        .all(|value| matches!(value, JsonValue::Bool(_)))
    {
        fields.field("type", "boolean")
    } else {
        fields.field(
            "type",
            &vec![LosslessString::from("boolean"), "string".into()],
        )
    };
    fields.field("enum", &values).finish()
}
fn object_schema(fields: impl IntoIterator<Item = (&'static str, JsonValue)>) -> JsonValue {
    let fields = fields.into_iter().collect::<Vec<_>>();
    ObjectEncoder::new()
        .field("type", "object")
        .field(
            "properties",
            &fields
                .iter()
                .fold(ObjectEncoder::new(), |object, (name, schema)| {
                    object.field(name, schema)
                })
                .finish(),
        )
        .field(
            "required",
            &fields
                .iter()
                .map(|(name, _)| LosslessString::from(*name))
                .collect::<Vec<_>>(),
        )
        .field("additionalProperties", &false)
        .finish()
}
fn output_object<'a>(
    value: &'a JsonValue,
    path: &str,
    known: &[&str],
    required: &[&str],
) -> Result<&'a JsonObject, Violation> {
    let JsonValue::Object(object) = value else {
        return Err(Violation::new(path, Code::WrongType, "an object"));
    };
    if declared(object, known).is_err() {
        return Err(Violation::new(
            path,
            Code::UnknownField,
            format!("only the fields {}", known.join(", ")),
        ));
    }
    if let Some(missing) = required
        .iter()
        .find(|key| object.get(&(**key).into()).is_none())
    {
        return Err(Violation::new(
            path,
            Code::MissingField,
            format!("the field {missing}"),
        ));
    }
    Ok(object)
}
fn present<'a>(object: &'a JsonObject, key: &str) -> &'a JsonValue {
    static ABSENT: JsonValue = JsonValue::Null;
    object.get(&key.into()).unwrap_or(&ABSENT)
}
fn options(values: impl IntoIterator<Item = JsonValue>) -> String {
    format!(
        "one of {}",
        ycoding_schema::stringify_json(&JsonValue::Array(values.into_iter().collect()))
    )
}
fn unit(value: &JsonValue, path: impl Fn() -> String) -> Result<f64, Violation> {
    match value {
        JsonValue::Number(value) if (0.0..=1.0).contains(value) => Ok(*value),
        JsonValue::Number(_) => Err(Violation::new(
            path(),
            Code::OutOfRange,
            "a number from 0 to 1",
        )),
        _ => Err(Violation::new(
            path(),
            Code::WrongType,
            "a number from 0 to 1",
        )),
    }
}
fn nonblank(text: &LosslessString, limit: usize) -> bool {
    text.code_units().count() <= limit
        && !text
            .code_units()
            .all(crate::process::guardrails::is_whitespace)
}
fn graded(value: &JsonValue, choices: &[JsonValue], path: &str) -> Result<Vec<Grade>, Violation> {
    let JsonValue::Array(grades) = value else {
        return Err(Violation::new(path, Code::WrongType, "an array"));
    };
    if grades.len() != choices.len() {
        return Err(Violation::new(
            path,
            Code::WrongCount,
            format!("exactly {} grades, one for each option", choices.len()),
        ));
    }
    let mut settled: Vec<Grade> = Vec::with_capacity(grades.len());
    for (index, grade) in grades.iter().enumerate() {
        let path = format!("{path}[{index}]");
        let fields = ["choice", "confidence", "evidence"];
        let grade = output_object(grade, &path, &fields, &fields)?;
        let choice = present(grade, "choice");
        if !choices.contains(choice) {
            return Err(Violation::new(
                format!("{path}.choice"),
                Code::UnknownOption,
                options(choices.iter().cloned()),
            ));
        }
        if settled.iter().any(|grade| grade.choice == *choice) {
            return Err(Violation::new(
                format!("{path}.choice"),
                Code::DuplicateOption,
                "each option exactly once",
            ));
        }
        let confidence = unit(present(grade, "confidence"), || {
            format!("{path}.confidence")
        })?;
        let evidence = match present(grade, "evidence") {
            JsonValue::String(evidence) if nonblank(evidence, 500) => evidence.clone(),
            _ => {
                return Err(Violation::new(
                    format!("{path}.evidence"),
                    Code::OutOfRange,
                    "nonblank text of at most 500 characters",
                ));
            }
        };
        settled.push(Grade {
            choice: choice.clone(),
            confidence,
            evidence,
        });
    }
    Ok(settled)
}
fn object<'a>(value: &'a JsonValue, fields: &[&str]) -> Result<&'a JsonObject, Error> {
    let JsonValue::Object(value) = value else {
        return Err(Error::InvalidRequest);
    };
    declared(value, fields)?;
    Ok(value)
}
fn declared(value: &JsonObject, fields: &[&str]) -> Result<(), Error> {
    if value
        .iter()
        .any(|(key, _)| !key.as_str().is_some_and(|key| fields.contains(&key)))
    {
        Err(Error::InvalidRequest)
    } else {
        Ok(())
    }
}
fn field<'a>(object: &'a JsonObject, key: &str) -> Result<&'a JsonValue, Error> {
    object.get(&key.into()).ok_or(Error::InvalidRequest)
}
fn decode_choices(value: &JsonValue, min: usize, max: usize) -> Result<Vec<JsonValue>, Error> {
    let JsonValue::Array(choices) = value else {
        return Err(Error::InvalidRequest);
    };
    if !(min..=max).contains(&choices.len()) {
        return Err(Error::InvalidRequest);
    }
    let values = choices
        .iter()
        .map(|choice| {
            let choice = object(choice, &["value", "description"])?;
            let value = field(choice, "value")?;
            match &value {
                JsonValue::String(text) => {
                    if !text
                        .as_str()
                        .is_some_and(|text| text.chars().any(|char| !char.is_whitespace()))
                    {
                        return Err(Error::InvalidRequest);
                    }
                }
                JsonValue::Bool(_) => {}
                _ => return Err(Error::InvalidRequest),
            }
            if let Some(description) = choice.get(&"description".into()) {
                text(description, 8192)?;
            }
            Ok(value.clone())
        })
        .collect::<Result<Vec<_>, _>>()?;
    if values
        .iter()
        .enumerate()
        .any(|(index, value)| values[..index].contains(value))
    {
        return Err(Error::InvalidRequest);
    }
    Ok(values)
}

fn unique_subset(
    value: &JsonValue,
    allowed: &[JsonValue],
    min: usize,
    max: usize,
    path: &str,
) -> Result<Vec<JsonValue>, Violation> {
    let JsonValue::Array(items) = value else {
        return Err(Violation::new(path, Code::WrongType, "an array"));
    };
    if !(min..=max).contains(&items.len()) {
        return Err(Violation::new(
            path,
            Code::WrongCount,
            if min == max {
                format!("exactly {min} options")
            } else {
                format!("{min} to {max} options")
            },
        ));
    }
    for (index, item) in items.iter().enumerate() {
        if !allowed.contains(item) {
            return Err(Violation::new(
                format!("{path}[{index}]"),
                Code::UnknownOption,
                options(allowed.iter().cloned()),
            ));
        }
        if items[..index].contains(item) {
            return Err(Violation::new(
                format!("{path}[{index}]"),
                Code::DuplicateOption,
                "each option at most once",
            ));
        }
    }
    Ok(items.clone())
}

fn text(value: &JsonValue, limit: usize) -> Result<LosslessString, Error> {
    let JsonValue::String(text) = value else {
        return Err(Error::InvalidRequest);
    };
    (1..=limit)
        .contains(&text.code_units().count())
        .then(|| text.clone())
        .ok_or(Error::InvalidRequest)
}
