use crate::{
    DecodeError, DecodeErrorKind, DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString,
    ObjectDecoder, ObjectEncoder,
};
pub type Id = LosslessString;
pub type Name = LosslessString;
#[derive(Clone, Debug, PartialEq)]
pub struct Conflicts {
    pub skills: Vec<Id>,
    pub instructions: Vec<crate::instruction::Key>,
}
impl DomainDecode for Conflicts {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            skills: o.field("skills")?,
            instructions: o.field("instructions")?,
        })
    }
}
impl DomainEncode for Conflicts {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("skills", &self.skills)
            .field("instructions", &self.instructions)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct DirectorySource {
    pub path: crate::schema::AbsolutePath,
}
impl DomainDecode for DirectorySource {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        o.literal("type", &JsonValue::String("directory".into()))?;
        Ok(Self {
            path: o.field("path")?,
        })
    }
}
impl DomainEncode for DirectorySource {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("type", &LosslessString::from("directory"))
            .field("path", &self.path)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct UrlSource {
    pub url: LosslessString,
}
impl DomainDecode for UrlSource {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        o.literal("type", &JsonValue::String("url".into()))?;
        Ok(Self {
            url: o.field("url")?,
        })
    }
}
impl DomainEncode for UrlSource {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("type", &LosslessString::from("url"))
            .field("url", &self.url)
            .finish()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Builtin,
    Project,
    Global,
    Directory,
    Url,
}
impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Project => "project",
            Self::Global => "global",
            Self::Directory => "directory",
            Self::Url => "url",
        }
    }
}
impl DomainDecode for SourceKind {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let value = LosslessString::decode_at(v, p)?;
        match value.as_str() {
            Some("builtin") => Ok(Self::Builtin),
            Some("project") => Ok(Self::Project),
            Some("global") => Ok(Self::Global),
            Some("directory") => Ok(Self::Directory),
            Some("url") => Ok(Self::Url),
            _ => Err(p.error(DecodeErrorKind::Expected("skill source kind"))),
        }
    }
}
impl DomainEncode for SourceKind {
    fn encode(&self) -> JsonValue {
        JsonValue::String(self.as_str().into())
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub id: Id,
    pub name: Name,
    pub description: Option<LosslessString>,
    pub slash: Option<bool>,
    pub autoinvoke: Option<bool>,
    pub conflicts: Option<Conflicts>,
    pub location: crate::schema::AbsolutePath,
    pub content: LosslessString,
    pub source: Option<SourceKind>,
}
impl DomainDecode for Info {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        Ok(Self {
            id: o.field("id")?,
            name: o.field("name")?,
            description: o.optional("description")?,
            slash: o.optional("slash")?,
            autoinvoke: o.optional("autoinvoke")?,
            conflicts: o.optional("conflicts")?,
            location: o.field("location")?,
            content: o.field("content")?,
            source: o.optional("source")?,
        })
    }
}
impl DomainEncode for Info {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("id", &self.id)
            .field("name", &self.name)
            .optional("description", &self.description)
            .optional("slash", &self.slash)
            .optional("autoinvoke", &self.autoinvoke)
            .optional("conflicts", &self.conflicts)
            .field("location", &self.location)
            .field("content", &self.content)
            .optional("source", &self.source)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct EmbeddedSource {
    pub skill: Info,
}
impl DomainDecode for EmbeddedSource {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        o.literal("type", &JsonValue::String("embedded".into()))?;
        Ok(Self {
            skill: o.field("skill")?,
        })
    }
}
impl DomainEncode for EmbeddedSource {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("type", &LosslessString::from("embedded"))
            .field("skill", &self.skill)
            .finish()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Directory(DirectorySource),
    Url(UrlSource),
    Embedded(EmbeddedSource),
}
impl DomainDecode for Source {
    fn decode_at(v: &JsonValue, p: &JsonPath) -> Result<Self, DecodeError> {
        let o = ObjectDecoder::new(v, p)?;
        match o.tag("type", &["directory", "url", "embedded"])?.as_str() {
            Some("directory") => DirectorySource::decode_at(v, p).map(Self::Directory),
            Some("url") => UrlSource::decode_at(v, p).map(Self::Url),
            Some("embedded") => EmbeddedSource::decode_at(v, p).map(Self::Embedded),
            _ => Err(p.error(DecodeErrorKind::Expected("skill source"))),
        }
    }
}
impl DomainEncode for Source {
    fn encode(&self) -> JsonValue {
        match self {
            Self::Directory(x) => x.encode(),
            Self::Url(x) => x.encode(),
            Self::Embedded(x) => x.encode(),
        }
    }
}
impl Source {
    pub fn equals(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Directory(a), Self::Directory(b)) => a.path == b.path,
            (Self::Url(a), Self::Url(b)) => a.url == b.url,
            (Self::Embedded(a), Self::Embedded(b)) => a.skill.id == b.skill.id,
            _ => false,
        }
    }
    pub fn key(&self) -> LosslessString {
        match self {
            Self::Directory(x) => {
                format!("directory:{}", x.path.as_lossless().as_str().unwrap_or("")).into()
            }
            Self::Url(x) => format!("url:{}", x.url.as_str().unwrap_or("")).into(),
            Self::Embedded(x) => format!("embedded:{}", x.skill.id.as_str().unwrap_or("")).into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_json, stringify_json};

    #[test]
    fn skill_info_preserves_legacy_shape_and_round_trips_source_kind() {
        let legacy_json = r#"{"id":"x","name":"n","location":"/a/SKILL.md","content":"c"}"#;
        let legacy = Info::decode(&parse_json(legacy_json).unwrap()).unwrap();
        assert_eq!(legacy.source, None);
        assert_eq!(stringify_json(&legacy.encode()), legacy_json);

        for (label, expected) in [
            ("builtin", SourceKind::Builtin),
            ("project", SourceKind::Project),
            ("global", SourceKind::Global),
            ("directory", SourceKind::Directory),
            ("url", SourceKind::Url),
        ] {
            let encoded = format!(
                r#"{{"id":"x","name":"n","location":"/a/SKILL.md","content":"c","source":"{label}"}}"#
            );
            let decoded = Info::decode(&parse_json(&encoded).unwrap()).unwrap();
            assert_eq!(decoded.source, Some(expected));
            assert_eq!(stringify_json(&decoded.encode()), encoded);
        }
        assert!(
            Info::decode(
                &parse_json(
                    r#"{"id":"x","name":"n","location":"/a/SKILL.md","content":"c","source":"other"}"#
                )
                .unwrap()
            )
            .is_err()
        );
    }
}
