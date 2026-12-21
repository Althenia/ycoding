use crate::{
    DecodeError, DecodeErrorKind, DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString,
    ObjectDecoder, ObjectEncoder,
};
pub type Id = LosslessString;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Builtin,
    Extension,
}
impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Extension => "extension",
        }
    }
}
impl DomainDecode for Kind {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let value = LosslessString::decode_at(v, p)?;
        match value.as_str() {
            Some("builtin") => Ok(Self::Builtin),
            Some("extension") => Ok(Self::Extension),
            _ => Err(p.error(DecodeErrorKind::Expected("plugin kind"))),
        }
    }
}
impl DomainEncode for Kind {
    fn encode(&self) -> JsonValue {
        JsonValue::String(self.as_str().into())
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub id: Id,
    pub kind: Option<Kind>,
    pub tools: Option<Vec<LosslessString>>,
}
impl DomainDecode for Info {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            id: o.field("id")?,
            kind: o.optional("kind")?,
            tools: o.optional("tools")?,
        })
    }
}
impl DomainEncode for Info {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("id", &self.id)
            .optional("kind", &self.kind)
            .optional("tools", &self.tools)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct AddedData {
    pub id: Id,
}
impl DomainDecode for AddedData {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        Ok(Self {
            id: ObjectDecoder::new(v, p)?.field("id")?,
        })
    }
}
impl DomainEncode for AddedData {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new().field("id", &self.id).finish()
    }
}
pub struct Added;
impl crate::event::EventType for Added {
    const TYPE: &'static str = "plugin.added";
    type Data = AddedData;
}
pub type AddedPayload = crate::event::EphemeralPayload<Added>;
pub struct Updated;
impl crate::event::EventType for Updated {
    const TYPE: &'static str = "plugin.updated";
    type Data = crate::server_event::ConnectedData;
}
pub type UpdatedPayload = crate::event::EphemeralPayload<Updated>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_json, stringify_json};

    #[test]
    fn plugin_info_preserves_legacy_shape_and_round_trips_kind_and_tools() {
        let legacy = Info::decode(&parse_json(r#"{"id":"ycoding.agent"}"#).unwrap()).unwrap();
        assert_eq!(legacy.kind, None);
        assert_eq!(legacy.tools, None);
        assert_eq!(
            stringify_json(&legacy.encode()),
            r#"{"id":"ycoding.agent"}"#
        );

        let full = Info::decode(
            &parse_json(r#"{"id":"company.policy","kind":"extension","tools":["company_lookup"]}"#)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(full.kind, Some(Kind::Extension));
        assert_eq!(full.tools, Some(vec!["company_lookup".into()]));
        assert_eq!(
            stringify_json(&full.encode()),
            r#"{"id":"company.policy","kind":"extension","tools":["company_lookup"]}"#
        );
        assert!(Info::decode(&parse_json(r#"{"id":"x","kind":"unknown"}"#).unwrap()).is_err());
    }
}
