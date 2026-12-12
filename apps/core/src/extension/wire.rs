use super::{Error, v6};
use prost::Message;
use ycoding_schema::{
    JsonObject, JsonValue, LosslessString,
    llm::{ToolContent, ToolFileContent, ToolTextContent},
};

pub const REVISION: u32 = 6;
pub const FRAME_BYTES: usize = 1_048_576;
pub const STARTUP_BYTES: usize = 16_384;
pub const VALUE_DEPTH: usize = 64;
pub const TOTAL_FIELDS: usize = 65536;
pub const MAX_SUBSCRIPTIONS: usize = 8;
pub const MAX_EVENT_FAMILIES: usize = 16;
pub const MAX_EVENT_DELIVERIES: usize = 8;
pub const EVENT_BYTES: usize = 65_536;
include!(concat!(env!("OUT_DIR"), "/extension_rules.rs"));

impl std::fmt::Debug for v6::AuthCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthCallback")
            .field("authorization", &self.authorization)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for v6::AuthSubmit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthSubmit")
            .field("authorization", &self.authorization)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for v6::AuthRefresh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthRefresh")
            .field("integration", &self.integration)
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for v6::AuthLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthLabel")
            .field("integration", &self.integration)
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for v6::AuthReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthReply")
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

pub fn encode<M: Message>(message: &M) -> Result<Vec<u8>, Error> {
    let bytes = message.encode_to_vec();
    if bytes.is_empty() || bytes.len() > FRAME_BYTES {
        return Err(Error::Protocol);
    }
    let mut frame = (bytes.len() as u32).to_le_bytes().to_vec();
    frame.extend(bytes);
    Ok(frame)
}

pub fn decode<M: Message + Default>(bytes: &[u8], name: &str) -> Result<M, Error> {
    if bytes.is_empty() || bytes.len() > FRAME_BYTES {
        return Err(Error::Protocol);
    }
    inspect(bytes, name, 0, 0, &mut 0)?;
    let message = M::decode(bytes).map_err(|_| Error::Protocol)?;
    if message.encode_to_vec() != bytes {
        return Err(Error::Protocol);
    }
    Ok(message)
}

fn varint(bytes: &[u8], offset: &mut usize) -> Result<u64, Error> {
    let mut value = 0;
    for shift in (0..70).step_by(7) {
        let byte = *bytes.get(*offset).ok_or(Error::Protocol)?;
        *offset += 1;
        if shift == 63 && byte > 1 {
            return Err(Error::Protocol);
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
    }
    Err(Error::Protocol)
}

fn inspect(
    bytes: &[u8],
    name: &str,
    depth: usize,
    values: usize,
    fields: &mut usize,
) -> Result<(), Error> {
    let values = values + usize::from(name == ".ycoding.extension.v6.Value");
    if values > VALUE_DEPTH || depth > VALUE_DEPTH * 3 + 8 {
        return Err(Error::Protocol);
    }
    let rule = MESSAGE_FIELDS
        .iter()
        .find(|(item, _)| *item == name)
        .ok_or(Error::Protocol)?
        .1;
    let mut offset = 0;
    while offset < bytes.len() {
        *fields += 1;
        if *fields > TOTAL_FIELDS {
            return Err(Error::Protocol);
        }
        let key = varint(bytes, &mut offset)?;
        if key >> 3 == 0 {
            return Err(Error::Protocol);
        }
        let count = match key & 7 {
            0 => {
                varint(bytes, &mut offset)?;
                0
            }
            1 => 8,
            2 => usize::try_from(varint(bytes, &mut offset)?).map_err(|_| Error::Protocol)?,
            5 => 4,
            _ => return Err(Error::Protocol),
        };
        let end = offset
            .checked_add(count)
            .filter(|end| *end <= bytes.len())
            .ok_or(Error::Protocol)?;
        if let Some((_, child)) = rule.iter().find(|(tag, _)| u64::from(*tag) == key >> 3) {
            if key & 7 != 2 {
                return Err(Error::Protocol);
            }
            inspect(&bytes[offset..end], child, depth + 1, values, fields)?;
        }
        offset = end;
    }
    Ok(())
}

#[derive(Default)]
pub struct Decoder {
    bytes: Vec<u8>,
}
impl Decoder {
    pub fn push(&mut self, bytes: &[u8], limit: usize) -> Result<Vec<v6::ChildFrame>, Error> {
        if self.bytes.len() + bytes.len() > FRAME_BYTES + 65540 {
            return Err(Error::Protocol);
        }
        self.bytes.extend_from_slice(bytes);
        let mut frames = Vec::new();
        let mut offset = 0;
        while self.bytes.len() - offset >= 4 {
            let count = u32::from_le_bytes(
                self.bytes[offset..offset + 4]
                    .try_into()
                    .map_err(|_| Error::Protocol)?,
            ) as usize;
            if count == 0 || count > limit {
                return Err(Error::Protocol);
            }
            if self.bytes.len() - offset - 4 < count {
                break;
            }
            frames.push(decode(
                &self.bytes[offset + 4..offset + 4 + count],
                ".ycoding.extension.v6.ChildFrame",
            )?);
            offset += 4 + count;
        }
        self.bytes.drain(..offset);
        Ok(frames)
    }
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

pub fn text(value: &LosslessString) -> v6::Text {
    v6::Text {
        encoding: Some(match value.as_str() {
            Some(value) => v6::text::Encoding::Utf8(value.into()),
            None => {
                v6::text::Encoding::Utf16Le(value.code_units().flat_map(u16::to_le_bytes).collect())
            }
        }),
    }
}

pub fn source(source: &ycoding_schema::tool_invocation::Source) -> v6::call::Source {
    match source {
        ycoding_schema::tool_invocation::Source::Assistant(source) => {
            v6::call::Source::Assistant(v6::AssistantSource {
                message_id: source
                    .message_id
                    .as_lossless()
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                call_id: text(&source.call_id),
            })
        }
        ycoding_schema::tool_invocation::Source::External(source) => {
            v6::call::Source::External(v6::ExternalSource {
                invocation_id: text(&source.invocation_id),
            })
        }
    }
}
pub fn read_text(value: v6::Text) -> Result<LosslessString, Error> {
    match value.encoding.ok_or(Error::Protocol)? {
        v6::text::Encoding::Utf8(value) => Ok(value.into()),
        v6::text::Encoding::Utf16Le(bytes) => {
            if bytes.len() % 2 != 0 {
                return Err(Error::Protocol);
            }
            let value = LosslessString::from_utf16(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .collect(),
            );
            if value.as_str().is_some() {
                return Err(Error::Protocol);
            }
            Ok(value)
        }
    }
}
pub fn value(value: &JsonValue) -> v6::Value {
    v6::Value {
        kind: Some(match value {
            JsonValue::Null => v6::value::Kind::Null(v6::Null {}),
            JsonValue::Bool(value) => v6::value::Kind::Boolean(*value),
            JsonValue::Number(value) => v6::value::Kind::Number(*value),
            JsonValue::String(value) => v6::value::Kind::String(text(value)),
            JsonValue::Array(items) => v6::value::Kind::List(v6::List {
                items: items.iter().map(self::value).collect(),
            }),
            JsonValue::Object(entries) => v6::value::Kind::Object(v6::Object {
                entries: entries
                    .iter()
                    .map(|(key, item)| v6::Entry {
                        key: text(key),
                        value: self::value(item),
                    })
                    .collect(),
            }),
        }),
    }
}
pub fn check_value(value: &JsonValue) -> Result<(), Error> {
    let mut pending = vec![(value, 1usize, 0usize)];
    let mut fields = 0usize;
    while let Some((value, depth, base)) = pending.pop() {
        if depth > VALUE_DEPTH {
            return Err(Error::Protocol);
        }
        let span = match value {
            JsonValue::Null => {
                fields += 1;
                1
            }
            JsonValue::Bool(_) => {
                fields += 1;
                0
            }
            JsonValue::Number(number) => {
                if !number.is_finite() {
                    return Err(Error::Protocol);
                }
                fields += 1;
                0
            }
            JsonValue::String(_) => {
                fields += 2;
                1
            }
            JsonValue::Array(items) => {
                fields += 1 + items.len();
                pending.extend(items.iter().map(|item| (item, depth + 1, base + 2)));
                1
            }
            JsonValue::Object(object) => {
                fields += 1 + object.len() * 4;
                pending.extend(object.iter().map(|(_, item)| (item, depth + 1, base + 3)));
                if object.is_empty() { 1 } else { 3 }
            }
        };
        if base + span > VALUE_DEPTH * 3 + 8 || fields > TOTAL_FIELDS {
            return Err(Error::Protocol);
        }
    }
    if self::value(value).encoded_len() > FRAME_BYTES {
        return Err(Error::Protocol);
    }
    Ok(())
}
pub fn read_value(value: v6::Value) -> Result<JsonValue, Error> {
    Ok(match value.kind.ok_or(Error::Protocol)? {
        v6::value::Kind::Null(_) => JsonValue::Null,
        v6::value::Kind::Boolean(value) => JsonValue::Bool(value),
        v6::value::Kind::Number(value) if value.is_finite() => JsonValue::Number(value),
        v6::value::Kind::Number(_) => return Err(Error::Protocol),
        v6::value::Kind::String(value) => JsonValue::String(read_text(value)?),
        v6::value::Kind::List(list) => JsonValue::Array(
            list.items
                .into_iter()
                .map(read_value)
                .collect::<Result<_, _>>()?,
        ),
        v6::value::Kind::Object(object) => {
            let mut result = JsonObject::new();
            for entry in object.entries {
                let key = read_text(entry.key)?;
                if result.get(&key).is_some() {
                    return Err(Error::Protocol);
                }
                result.insert(key, read_value(entry.value)?);
            }
            JsonValue::Object(result)
        }
    })
}
pub fn read_output(output: v6::Output) -> Result<ycoding_ai::llm::ToolOutput, Error> {
    Ok(ycoding_ai::llm::ToolOutput {
        structured: read_value(output.structured)?,
        content: output
            .content
            .into_iter()
            .map(|item| {
                Ok(match item.kind.ok_or(Error::Protocol)? {
                    v6::content::Kind::Text(value) => ToolContent::Text(ToolTextContent {
                        text: read_text(value)?,
                    }),
                    v6::content::Kind::File(file) => ToolContent::File(ToolFileContent {
                        uri: read_text(file.uri)?,
                        mime: read_text(file.mime)?,
                        name: file.name.map(read_text).transpose()?,
                    }),
                })
            })
            .collect::<Result<_, Error>>()?,
    })
}
