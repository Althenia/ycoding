use crate::{
    DecodeError, DecodeErrorKind, DomainDecode, DomainEncode, JsonObject, JsonPath, JsonValue,
    LosslessString, ObjectDecoder, ObjectEncoder,
};
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Id(LosslessString);
impl Id {
    pub fn heap_bytes(&self) -> usize {
        self.0.heap_bytes()
    }
}
impl DomainDecode for Id {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        crate::domain::branded_string(v, "frm_", p).map(Self)
    }
}
impl DomainEncode for Id {
    fn encode(&self) -> JsonValue {
        self.0.encode()
    }
}
pub type Metadata = JsonObject;
crate::schema::literal_enum_type!(NativeReplyKind, { DotsNative => "dots-native" });
crate::schema::record_type!(NativeReplySource {
    kind: NativeReplyKind => "kind",
    profile: crate::dots::Identity => "profile",
    credential_id: crate::dots::Identity => "credentialID",
    account_id: crate::dots::Identity => "accountID",
    account_generation: crate::schema::NonNegativeInt => "accountGeneration",
    environment_id: crate::dots::Identity => "environmentID",
    connection_id: crate::dots::Identity => "connectionID",
    client_id: crate::dots::Identity => "clientID",
    stream_id: crate::dots::Identity => "streamID",
    root_session_id: crate::session_id::SessionId => "rootSessionID",
    access_revision: crate::schema::NonNegativeInt => "accessRevision",
    request_id: crate::dots::Identity => "requestID",
} {});
crate::schema::literal_enum_type!(DelegatedReplyKind, { DotsDelegation => "dots-delegation" });
crate::schema::record_type!(DelegatedReplySource {
    kind: DelegatedReplyKind => "kind", anchor_session_id: crate::session_id::SessionId => "anchorSessionID",
    delegation_id: crate::dots::DeviceIdentity => "delegationID", revision: crate::schema::PositiveInt => "revision",
    exchange_id: crate::dots::DeviceIdentity => "exchangeID",
} {});
crate::schema::literal_enum_type!(DotsClientReplyKind, { DotsClient => "dots-client" });
crate::schema::record_type!(DotsClientReplySource {
    kind: DotsClientReplyKind => "kind", anchor_session_id: crate::session_id::SessionId => "anchorSessionID",
    binding_id: crate::dots::DeviceIdentity => "bindingID", delegation_id: crate::dots::DeviceIdentity => "delegationID",
    revision: crate::schema::PositiveInt => "revision", exchange_id: crate::dots::DeviceIdentity => "exchangeID",
    principal: crate::mcp_events::Principal => "principal",
} {});
#[derive(Clone, Debug, PartialEq)]
pub enum ExternalReplySource {
    Delegated(DelegatedReplySource),
    Client(DotsClientReplySource),
    Native(NativeReplySource),
}
impl DomainDecode for ExternalReplySource {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        match ObjectDecoder::new(value, path)?
            .field::<LosslessString>("kind")?
            .as_str()
        {
            Some("dots-native") => NativeReplySource::decode_at(value, path).map(Self::Native),
            Some("dots-client") => DotsClientReplySource::decode_at(value, path).map(Self::Client),
            Some("dots-delegation") => {
                DelegatedReplySource::decode_at(value, path).map(Self::Delegated)
            }
            _ => Err(path
                .key("kind")
                .error(DecodeErrorKind::Expected("external reply source"))),
        }
    }
}
impl DomainEncode for ExternalReplySource {
    fn encode(&self) -> JsonValue {
        match self {
            Self::Delegated(value) => value.encode(),
            Self::Client(value) => value.encode(),
            Self::Native(value) => value.encode(),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct ReplySource(pub JsonObject);
impl DomainDecode for ReplySource {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        let object = ObjectDecoder::new(value, path)?;
        let encoded = if object.field::<LosslessString>("kind")?.as_str() == Some("coordinator") {
            let via = object.optional::<LosslessString>("via")?;
            if let Some(via) = &via {
                crate::domain::literal_enum(
                    &via.encode(),
                    &[
                        "auto-answer",
                        "approve-for-me",
                        "yolo",
                        "goal",
                        "coordination",
                    ],
                    &path.key("via"),
                )?;
            }
            let confidence = object.optional::<f64>("confidence")?;
            if let Some(confidence) = confidence {
                crate::domain::number_range(
                    &confidence.encode(),
                    0.0,
                    1.0,
                    &path.key("confidence"),
                )?;
            }
            let rationale = object.optional::<LosslessString>("rationale")?;
            if let Some(value) = &rationale
                && (value.len() > 500 || !value.code_units().any(|unit| !matches!(unit, 9..=13 | 32 | 160 | 5760 | 8192..=8202 | 8232 | 8233 | 8239 | 8287 | 12288 | 65279)))
            {
                return Err(path.key("rationale").error(DecodeErrorKind::Expected("bounded non-whitespace rationale")));
            }
            ObjectEncoder::new()
                .field("kind", "coordinator")
                .field(
                    "coordinatorSessionID",
                    &object.field::<LosslessString>("coordinatorSessionID")?,
                )
                .optional("groupID", &object.optional::<LosslessString>("groupID")?)
                .optional("via", &via)
                .optional("confidence", &confidence)
                .optional("rationale", &rationale)
                .finish()
        } else {
            ExternalReplySource::decode_at(value, path)?.encode()
        };
        let JsonValue::Object(object) = encoded else {
            unreachable!()
        };
        Ok(Self(object))
    }
}
impl DomainEncode for ReplySource {
    fn encode(&self) -> JsonValue {
        JsonValue::Object(self.0.clone())
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Option {
    pub value: LosslessString,
    pub label: LosslessString,
    pub description: std::option::Option<LosslessString>,
}
impl DomainDecode for Option {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            value: o.field("value")?,
            label: o.field("label")?,
            description: o.optional("description")?,
        })
    }
}
impl DomainEncode for Option {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("value", &self.value)
            .field("label", &self.label)
            .optional("description", &self.description)
            .finish()
    }
}
crate::schema::literal_enum_type!(WhenOp,{Eq=>"eq",Neq=>"neq"});
#[derive(Clone, Debug, PartialEq)]
pub enum WhenValue {
    String(LosslessString),
    Number(f64),
    Boolean(bool),
}
impl DomainDecode for WhenValue {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        match v {
            JsonValue::String(x) => Ok(Self::String(x.clone())),
            JsonValue::Number(_) => crate::domain::finite_number(v, p).map(Self::Number),
            JsonValue::Bool(x) => Ok(Self::Boolean(*x)),
            _ => Err(p.error(DecodeErrorKind::Expected("string, number, or boolean"))),
        }
    }
}
impl DomainEncode for WhenValue {
    fn encode(&self) -> JsonValue {
        match self {
            Self::String(x) => x.encode(),
            Self::Number(x) => x.encode(),
            Self::Boolean(x) => x.encode(),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct When {
    pub key: LosslessString,
    pub op: WhenOp,
    pub value: WhenValue,
}
impl DomainDecode for When {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            key: o.field("key")?,
            op: o.field("op")?,
            value: o.field("value")?,
        })
    }
}
impl DomainEncode for When {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("key", &self.key)
            .field("op", &self.op)
            .field("value", &self.value)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Base {
    pub key: LosslessString,
    pub title: std::option::Option<LosslessString>,
    pub description: std::option::Option<LosslessString>,
    pub required: std::option::Option<bool>,
    pub when: std::option::Option<Vec<When>>,
}
impl Base {
    fn decode(o: &ObjectDecoder<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            key: o.field("key")?,
            title: o.optional("title")?,
            description: o.optional("description")?,
            required: o.optional("required")?,
            when: o.optional("when")?,
        })
    }
    fn encode(&self, o: ObjectEncoder) -> ObjectEncoder {
        o.field("key", &self.key)
            .optional("title", &self.title)
            .optional("description", &self.description)
            .optional("required", &self.required)
            .optional("when", &self.when)
    }
}
crate::schema::literal_enum_type!(StringFormat,{Email=>"email",Uri=>"uri",Date=>"date",DateTime=>"date-time"});
#[derive(Clone, Debug, PartialEq)]
pub struct StringField {
    pub base: Base,
    pub format: std::option::Option<StringFormat>,
    pub min_length: std::option::Option<crate::schema::NonNegativeInt>,
    pub max_length: std::option::Option<crate::schema::NonNegativeInt>,
    pub pattern: std::option::Option<LosslessString>,
    pub placeholder: std::option::Option<LosslessString>,
    pub default: std::option::Option<LosslessString>,
    pub options: std::option::Option<Vec<Option>>,
    pub custom: std::option::Option<bool>,
}
impl DomainDecode for StringField {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        o.literal("type", &JsonValue::String("string".into()))?;
        Ok(Self {
            base: Base::decode(&o)?,
            format: o.optional("format")?,
            min_length: o.optional("minLength")?,
            max_length: o.optional("maxLength")?,
            pattern: o.optional("pattern")?,
            placeholder: o.optional("placeholder")?,
            default: o.optional("default")?,
            options: o.optional("options")?,
            custom: o.optional("custom")?,
        })
    }
}
impl DomainEncode for StringField {
    fn encode(&self) -> JsonValue {
        self.base
            .encode(ObjectEncoder::new())
            .field("type", &LosslessString::from("string"))
            .optional("format", &self.format)
            .optional("minLength", &self.min_length)
            .optional("maxLength", &self.max_length)
            .optional("pattern", &self.pattern)
            .optional("placeholder", &self.placeholder)
            .optional("default", &self.default)
            .optional("options", &self.options)
            .optional("custom", &self.custom)
            .finish()
    }
}
fn finite(
    o: &ObjectDecoder<'_>,
    p: &JsonPath,
    key: &str,
) -> Result<std::option::Option<f64>, DecodeError> {
    o.optional::<JsonValue>(key)?
        .map(|value| crate::domain::finite_number(&value, &p.key(key)))
        .transpose()
}
#[derive(Clone, Debug, PartialEq)]
pub struct NumberField {
    pub base: Base,
    pub minimum: std::option::Option<f64>,
    pub maximum: std::option::Option<f64>,
    pub default: std::option::Option<f64>,
}
impl DomainDecode for NumberField {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        o.literal("type", &JsonValue::String("number".into()))?;
        Ok(Self {
            base: Base::decode(&o)?,
            minimum: finite(&o, p, "minimum")?,
            maximum: finite(&o, p, "maximum")?,
            default: finite(&o, p, "default")?,
        })
    }
}
impl DomainEncode for NumberField {
    fn encode(&self) -> JsonValue {
        self.base
            .encode(ObjectEncoder::new())
            .field("type", &LosslessString::from("number"))
            .optional("minimum", &self.minimum)
            .optional("maximum", &self.maximum)
            .optional("default", &self.default)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct IntegerField {
    pub base: Base,
    pub minimum: std::option::Option<f64>,
    pub maximum: std::option::Option<f64>,
    pub default: std::option::Option<f64>,
}
impl DomainDecode for IntegerField {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        o.literal("type", &JsonValue::String("integer".into()))?;
        Ok(Self {
            base: Base::decode(&o)?,
            minimum: finite(&o, p, "minimum")?,
            maximum: finite(&o, p, "maximum")?,
            default: finite(&o, p, "default")?,
        })
    }
}
impl DomainEncode for IntegerField {
    fn encode(&self) -> JsonValue {
        self.base
            .encode(ObjectEncoder::new())
            .field("type", &LosslessString::from("integer"))
            .optional("minimum", &self.minimum)
            .optional("maximum", &self.maximum)
            .optional("default", &self.default)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct BooleanField {
    pub base: Base,
    pub default: std::option::Option<bool>,
}
impl DomainDecode for BooleanField {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        o.literal("type", &JsonValue::String("boolean".into()))?;
        Ok(Self {
            base: Base::decode(&o)?,
            default: o.optional("default")?,
        })
    }
}
impl DomainEncode for BooleanField {
    fn encode(&self) -> JsonValue {
        self.base
            .encode(ObjectEncoder::new())
            .field("type", &LosslessString::from("boolean"))
            .optional("default", &self.default)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct MultiselectField {
    pub base: Base,
    pub options: Vec<Option>,
    pub min_items: std::option::Option<crate::schema::NonNegativeInt>,
    pub max_items: std::option::Option<crate::schema::NonNegativeInt>,
    pub custom: std::option::Option<bool>,
    pub default: std::option::Option<Vec<LosslessString>>,
}
impl DomainDecode for MultiselectField {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        o.literal("type", &JsonValue::String("multiselect".into()))?;
        Ok(Self {
            base: Base::decode(&o)?,
            options: o.field("options")?,
            min_items: o.optional("minItems")?,
            max_items: o.optional("maxItems")?,
            custom: o.optional("custom")?,
            default: o.optional("default")?,
        })
    }
}
impl DomainEncode for MultiselectField {
    fn encode(&self) -> JsonValue {
        self.base
            .encode(ObjectEncoder::new())
            .field("type", &LosslessString::from("multiselect"))
            .field("options", &self.options)
            .optional("minItems", &self.min_items)
            .optional("maxItems", &self.max_items)
            .optional("custom", &self.custom)
            .optional("default", &self.default)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalField {
    pub key: LosslessString,
    pub title: std::option::Option<LosslessString>,
    pub description: std::option::Option<LosslessString>,
    pub url: LosslessString,
}
impl DomainDecode for ExternalField {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        o.literal("type", &JsonValue::String("external".into()))?;
        Ok(Self {
            key: o.field("key")?,
            title: o.optional("title")?,
            description: o.optional("description")?,
            url: o.field("url")?,
        })
    }
}
impl DomainEncode for ExternalField {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("key", &self.key)
            .field("type", &LosslessString::from("external"))
            .field("url", &self.url)
            .optional("title", &self.title)
            .optional("description", &self.description)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Field {
    String(StringField),
    Number(NumberField),
    Integer(IntegerField),
    Boolean(BooleanField),
    Multiselect(MultiselectField),
    External(ExternalField),
}
impl DomainDecode for Field {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        match o
            .tag(
                "type",
                &[
                    "string",
                    "number",
                    "integer",
                    "boolean",
                    "multiselect",
                    "external",
                ],
            )?
            .as_str()
        {
            Some("string") => StringField::decode_at(v, p).map(Self::String),
            Some("number") => NumberField::decode_at(v, p).map(Self::Number),
            Some("integer") => IntegerField::decode_at(v, p).map(Self::Integer),
            Some("boolean") => BooleanField::decode_at(v, p).map(Self::Boolean),
            Some("multiselect") => MultiselectField::decode_at(v, p).map(Self::Multiselect),
            Some("external") => ExternalField::decode_at(v, p).map(Self::External),
            _ => Err(p.error(DecodeErrorKind::Expected("form field"))),
        }
    }
}
impl DomainEncode for Field {
    fn encode(&self) -> JsonValue {
        match self {
            Self::String(x) => x.encode(),
            Self::Number(x) => x.encode(),
            Self::Integer(x) => x.encode(),
            Self::Boolean(x) => x.encode(),
            Self::Multiselect(x) => x.encode(),
            Self::External(x) => x.encode(),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Fields(pub Vec<Field>);
impl DomainDecode for Fields {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let values = Vec::<Field>::decode_at(v, p)?;
        if values.is_empty() {
            Err(p.error(DecodeErrorKind::Length {
                minimum: 1,
                maximum: usize::MAX,
            }))
        } else {
            Ok(Self(values))
        }
    }
}
impl DomainEncode for Fields {
    fn encode(&self) -> JsonValue {
        self.0.encode()
    }
}
fn assessment_text(
    o: &ObjectDecoder<'_>,
    p: &JsonPath,
    key: &str,
) -> Result<LosslessString, DecodeError> {
    let path = p.key(key);
    let text = crate::domain::bounded_string(&o.field::<JsonValue>(key)?, 0, 500, &path)?;
    if !crate::guardrail::has_non_whitespace(&text) {
        return Err(path.error(DecodeErrorKind::Expected("non-blank text")));
    }
    Ok(text)
}
#[derive(Clone, Debug, PartialEq)]
pub struct OptionGrade {
    pub choice: LosslessString,
    pub confidence: crate::guardrail::Confidence,
    pub evidence: LosslessString,
}
impl DomainDecode for OptionGrade {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            choice: o.field("choice")?,
            confidence: o.field("confidence")?,
            evidence: assessment_text(&o, p, "evidence")?,
        })
    }
}
impl DomainEncode for OptionGrade {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("choice", &self.choice)
            .field("confidence", &self.confidence)
            .field("evidence", &self.evidence)
            .finish()
    }
}
crate::schema::literal_enum_type!(FieldAssessmentStatus, { Pending => "pending", Assessed => "assessed", Unavailable => "unavailable", NotAssessed => "not_assessed" });
#[derive(Clone, Debug, PartialEq)]
pub struct FieldAssessment {
    pub key: LosslessString,
    pub status: FieldAssessmentStatus,
    pub reason: LosslessString,
    pub grades: std::option::Option<Vec<OptionGrade>>,
    pub recommendation: std::option::Option<Vec<LosslessString>>,
    pub confidence: std::option::Option<crate::guardrail::Confidence>,
}
impl DomainDecode for FieldAssessment {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            key: o.field("key")?,
            status: o.field("status")?,
            reason: assessment_text(&o, p, "reason")?,
            grades: o.optional("grades")?,
            recommendation: o.optional("recommendation")?,
            confidence: o.optional("confidence")?,
        })
    }
}
impl DomainEncode for FieldAssessment {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("key", &self.key)
            .field("status", &self.status)
            .field("reason", &self.reason)
            .optional("grades", &self.grades)
            .optional("recommendation", &self.recommendation)
            .optional("confidence", &self.confidence)
            .finish()
    }
}
crate::schema::literal_enum_type!(AssessmentMode, { Manual => "manual", ApproveForMe => "approve_for_me", Auto => "auto", Yolo => "yolo" });
crate::schema::record_type!(Assessment {
    mode: AssessmentMode => "mode",
    source_session_id: LosslessString => "sourceSessionID",
    fields: Vec<FieldAssessment> => "fields",
} {});
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub id: Id,
    pub session_id: LosslessString,
    pub title: LosslessString,
    pub metadata: std::option::Option<Metadata>,
    pub fields: Fields,
    pub coordination_escalation: std::option::Option<crate::coordination::Escalation>,
    pub assessment: std::option::Option<Assessment>,
    pub created: std::option::Option<crate::schema::NonNegativeInt>,
}
impl DomainDecode for Info {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            id: o.field("id")?,
            session_id: o.field("sessionID")?,
            title: o.field("title")?,
            metadata: o.optional("metadata")?,
            fields: o.field("fields")?,
            coordination_escalation: o.optional("coordinationEscalation")?,
            assessment: o.optional("assessment")?,
            created: o.optional("created")?,
        })
    }
}
impl DomainEncode for Info {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("id", &self.id)
            .field("sessionID", &self.session_id)
            .field("title", &self.title)
            .optional("metadata", &self.metadata)
            .field("fields", &self.fields)
            .optional("coordinationEscalation", &self.coordination_escalation)
            .optional("assessment", &self.assessment)
            .optional("created", &self.created)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    String(LosslessString),
    Number(f64),
    Boolean(bool),
    Strings(Vec<LosslessString>),
}
impl DomainDecode for Value {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        match v {
            JsonValue::String(x) => Ok(Self::String(x.clone())),
            JsonValue::Number(x) => Ok(Self::Number(*x)),
            JsonValue::Bool(x) => Ok(Self::Boolean(*x)),
            JsonValue::Array(_) => Vec::<LosslessString>::decode_at(v, p).map(Self::Strings),
            _ => Err(p.error(DecodeErrorKind::Expected("form value"))),
        }
    }
}
impl DomainEncode for Value {
    fn encode(&self) -> JsonValue {
        match self {
            Self::String(x) => x.encode(),
            Self::Number(x) => x.encode(),
            Self::Boolean(x) => x.encode(),
            Self::Strings(x) => x.encode(),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Answer(pub JsonObject);
impl DomainDecode for Answer {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let JsonValue::Object(map) = v else {
            return Err(p.error(DecodeErrorKind::Expected("object")));
        };
        for (k, val) in map.iter() {
            Value::decode_at(val, &p.key(k.clone()))?;
        }
        Ok(Self(map.clone()))
    }
}
impl DomainEncode for Answer {
    fn encode(&self) -> JsonValue {
        JsonValue::Object(self.0.clone())
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Pending,
    Answered(Answer),
    Cancelled,
    TimedOut { seconds: crate::schema::PositiveInt },
    Deferred { item_id: crate::session_review::Id },
}
impl DomainDecode for State {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        match o
            .tag(
                "status",
                &["pending", "answered", "cancelled", "timed_out", "deferred"],
            )?
            .as_str()
        {
            Some("pending") => Ok(Self::Pending),
            Some("answered") => Ok(Self::Answered(o.field("answer")?)),
            Some("cancelled") => Ok(Self::Cancelled),
            Some("timed_out") => Ok(Self::TimedOut {
                seconds: o.field("seconds")?,
            }),
            Some("deferred") => Ok(Self::Deferred {
                item_id: o.field("itemID")?,
            }),
            _ => Err(p.error(DecodeErrorKind::Expected("form state"))),
        }
    }
}
impl DomainEncode for State {
    fn encode(&self) -> JsonValue {
        match self {
            Self::Pending => ObjectEncoder::new()
                .field("status", &LosslessString::from("pending"))
                .finish(),
            Self::Answered(x) => ObjectEncoder::new()
                .field("status", &LosslessString::from("answered"))
                .field("answer", x)
                .finish(),
            Self::Cancelled => ObjectEncoder::new()
                .field("status", &LosslessString::from("cancelled"))
                .finish(),
            Self::TimedOut { seconds } => ObjectEncoder::new()
                .field("status", &LosslessString::from("timed_out"))
                .field("seconds", seconds)
                .finish(),
            Self::Deferred { item_id } => ObjectEncoder::new()
                .field("status", &LosslessString::from("deferred"))
                .field("itemID", item_id)
                .finish(),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub answer: Answer,
}
impl DomainDecode for Reply {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        Ok(Self {
            answer: ObjectDecoder::new(v, p)?.field("answer")?,
        })
    }
}
impl DomainEncode for Reply {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new().field("answer", &self.answer).finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct CreatedData {
    pub form: Info,
}
impl DomainDecode for CreatedData {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        Ok(Self {
            form: ObjectDecoder::new(v, p)?.field("form")?,
        })
    }
}
impl DomainEncode for CreatedData {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new().field("form", &self.form).finish()
    }
}
pub struct Created;
impl crate::event::EventType for Created {
    const TYPE: &'static str = "form.created";
    type Data = CreatedData;
}
#[derive(Clone, Debug, PartialEq)]
pub struct RepliedData {
    pub source: std::option::Option<ReplySource>,
    pub id: Id,
    pub session_id: LosslessString,
    pub answer: Answer,
}
impl DomainDecode for RepliedData {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            source: o.optional("source")?,
            id: o.field("id")?,
            session_id: o.field("sessionID")?,
            answer: o.field("answer")?,
        })
    }
}
impl DomainEncode for RepliedData {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .optional("source", &self.source)
            .field("id", &self.id)
            .field("sessionID", &self.session_id)
            .field("answer", &self.answer)
            .finish()
    }
}
pub struct Replied;
impl crate::event::EventType for Replied {
    const TYPE: &'static str = "form.replied";
    type Data = RepliedData;
}
#[derive(Clone, Debug, PartialEq)]
pub struct CancelledData {
    pub id: Id,
    pub session_id: LosslessString,
}
impl DomainDecode for CancelledData {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            id: o.field("id")?,
            session_id: o.field("sessionID")?,
        })
    }
}
impl DomainEncode for CancelledData {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("id", &self.id)
            .field("sessionID", &self.session_id)
            .finish()
    }
}
pub struct Cancelled;
impl crate::event::EventType for Cancelled {
    const TYPE: &'static str = "form.cancelled";
    type Data = CancelledData;
}
#[derive(Clone, Debug, PartialEq)]
pub struct TimedOutData {
    pub id: Id,
    pub session_id: LosslessString,
}
impl DomainDecode for TimedOutData {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            id: o.field("id")?,
            session_id: o.field("sessionID")?,
        })
    }
}
impl DomainEncode for TimedOutData {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("id", &self.id)
            .field("sessionID", &self.session_id)
            .finish()
    }
}
pub struct TimedOut;
impl crate::event::EventType for TimedOut {
    const TYPE: &'static str = "form.timed_out";
    type Data = TimedOutData;
}
#[derive(Clone, Debug, PartialEq)]
pub struct DeferredData {
    pub id: Id,
    pub session_id: LosslessString,
    pub item_id: crate::session_review::Id,
}
impl DomainDecode for DeferredData {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            id: o.field("id")?,
            session_id: o.field("sessionID")?,
            item_id: o.field("itemID")?,
        })
    }
}
impl DomainEncode for DeferredData {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("id", &self.id)
            .field("sessionID", &self.session_id)
            .field("itemID", &self.item_id)
            .finish()
    }
}
pub struct Deferred;
impl crate::event::EventType for Deferred {
    const TYPE: &'static str = "form.deferred";
    type Data = DeferredData;
}
crate::schema::record_type!(AssessedData {
    id: Id => "id",
    session_id: LosslessString => "sessionID",
    assessment: Assessment => "assessment",
} {});
pub struct Assessed;
impl crate::event::EventType for Assessed {
    const TYPE: &'static str = "form.assessed";
    type Data = AssessedData;
}
