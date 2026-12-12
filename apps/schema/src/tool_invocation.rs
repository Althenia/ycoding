use crate::{
    DecodeError, DecodeErrorKind, DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString,
    ObjectDecoder, ObjectEncoder, schema::NonNegativeInt, session_message,
};

#[derive(Clone, Debug, PartialEq)]
pub struct AssistantSource {
    pub message_id: session_message::Id,
    pub call_id: LosslessString,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExternalSource {
    pub invocation_id: LosslessString,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Assistant(AssistantSource),
    External(ExternalSource),
}

impl Source {
    pub fn assistant(&self) -> Option<&AssistantSource> {
        match self {
            Self::Assistant(source) => Some(source),
            Self::External(_) => None,
        }
    }

    pub fn external(&self) -> Option<&ExternalSource> {
        match self {
            Self::Assistant(_) => None,
            Self::External(source) => Some(source),
        }
    }

    pub fn identity(&self) -> (&LosslessString, &LosslessString) {
        match self {
            Self::Assistant(source) => (source.message_id.as_lossless(), &source.call_id),
            Self::External(source) => (&source.invocation_id, &source.invocation_id),
        }
    }

    pub fn message_id(&self) -> Option<&session_message::Id> {
        self.assistant().map(|source| &source.message_id)
    }

    pub fn call_id(&self) -> &LosslessString {
        match self {
            Self::Assistant(source) => &source.call_id,
            Self::External(source) => &source.invocation_id,
        }
    }
}

impl DomainDecode for Source {
    fn decode_at(value: &JsonValue, path: &JsonPath) -> Result<Self, DecodeError> {
        let object = ObjectDecoder::new(value, path)?;
        let kind: Option<LosslessString> = object.optional("type")?;
        match kind.as_ref().and_then(LosslessString::as_str) {
            Some("tool") | None => Ok(Self::Assistant(AssistantSource {
                message_id: object.field("messageID")?,
                call_id: object.field("callID")?,
            })),
            Some("external") => {
                let invocation_id: LosslessString = object.field("invocationID")?;
                if invocation_id.is_empty() || invocation_id.len() > 256 {
                    return Err(path.key("invocationID").error(DecodeErrorKind::Expected(
                        "bounded external invocation identity",
                    )));
                }
                Ok(Self::External(ExternalSource { invocation_id }))
            }
            _ => Err(path
                .key("type")
                .error(DecodeErrorKind::Expected("tool invocation source"))),
        }
    }
}

impl DomainEncode for Source {
    fn encode(&self) -> JsonValue {
        match self {
            Self::Assistant(source) => ObjectEncoder::new()
                .field("type", "tool")
                .field("messageID", &source.message_id)
                .field("callID", &source.call_id)
                .finish(),
            Self::External(source) => ObjectEncoder::new()
                .field("type", "external")
                .field("invocationID", &source.invocation_id)
                .finish(),
        }
    }
}

crate::schema::literal_enum_type!(Status, { Completed => "completed", Error => "error" });
crate::schema::record_type!(Settled {
    id: LosslessString => "id",
    index: NonNegativeInt => "index",
    name: LosslessString => "name",
    tool: LosslessString => "tool",
    status: Status => "status",
} {
    input: JsonValue => "input",
    structured: JsonValue => "structured",
});
