use super::{Event, Message, Pending, TranscriptBody};
use std::{any::Any, cmp::Reverse, collections::BTreeMap};
use ycoding_schema::{JsonObject, JsonValue, LosslessString};

pub(crate) const RECORD_BYTES: usize = crate::compression::SAVED_BYTES;
const TARGET_BYTES: usize = RECORD_BYTES / 2 - 1;
const KEPT_UNITS: [usize; 3] = [512 * 1024, 32 * 1024, 2 * 1024];
const NOTE_UNITS: usize = 128;

#[derive(Clone, Copy)]
struct Candidate {
    id: usize,
    units: usize,
    inline: bool,
}

impl Candidate {
    fn saving(self, kept: usize) -> usize {
        let kept = if self.inline { 0 } else { kept };
        self.units.saturating_sub(kept + NOTE_UNITS) * 2
    }
}

fn data(record: &mut dyn Any) -> Option<&mut JsonValue> {
    if record.is::<Event>() {
        return record.downcast_mut::<Event>().map(|event| &mut event.data);
    }
    if record.is::<Message>() {
        return record
            .downcast_mut::<Message>()
            .map(|message| &mut message.data);
    }
    if record.is::<TranscriptBody>() {
        return record
            .downcast_mut::<TranscriptBody>()
            .and_then(|body| body.data.as_mut());
    }
    record
        .downcast_mut::<Pending>()
        .map(|pending| &mut pending.data)
}

pub(crate) fn oversized<R: Any + Clone>(record: &R, bytes: usize) -> Option<R> {
    let kind = record as &dyn Any;
    let shortened = kind.is::<Event>()
        || kind.is::<Message>()
        || kind.is::<Pending>()
        || kind.is::<TranscriptBody>();
    if bytes <= RECORD_BYTES || !shortened {
        return None;
    }
    let mut record = record.clone();
    bound(&mut record, bytes);
    Some(record)
}

pub(crate) fn oversized_message(row: &Message) -> Option<Message> {
    let fields = [&row.id, &row.session_id, &row.type_]
        .into_iter()
        .map(|text| 8 + text.len() * 2)
        .sum::<usize>();
    oversized(row, fields + 3 * 8 + stored_bytes(&row.data))
}

fn stored_bytes(value: &JsonValue) -> usize {
    match value {
        JsonValue::Null | JsonValue::Bool(_) => 1,
        JsonValue::Number(_) => 9,
        JsonValue::String(text) => 9 + text.len() * 2,
        JsonValue::Array(items) => 9 + items.iter().map(stored_bytes).sum::<usize>(),
        JsonValue::Object(object) => {
            9 + object
                .iter()
                .map(|(name, item)| 8 + name.len() * 2 + stored_bytes(item))
                .sum::<usize>()
        }
    }
}

pub(crate) fn bound(record: &mut dyn Any, bytes: usize) {
    if bytes <= RECORD_BYTES {
        return;
    }
    let Some(value) = data(record) else {
        return;
    };
    let excess = bytes - TARGET_BYTES;
    let mut candidates = Vec::new();
    collect(value, false, &mut 0, &mut candidates);
    let kept = KEPT_UNITS
        .into_iter()
        .find(|kept| {
            candidates
                .iter()
                .map(|candidate| candidate.saving(*kept))
                .sum::<usize>()
                >= excess
        })
        .unwrap_or(KEPT_UNITS[KEPT_UNITS.len() - 1]);
    candidates.sort_by_key(|candidate| Reverse(candidate.units));
    let mut saved = 0;
    let chosen = candidates
        .into_iter()
        .filter(|candidate| candidate.saving(kept) > 0)
        .take_while(|candidate| {
            let needed = saved < excess;
            saved += candidate.saving(kept);
            needed
        })
        .map(|candidate| (candidate.id, candidate.inline))
        .collect();
    cut(value, kept, &chosen, &mut 0);
}

fn string<'a>(object: &'a JsonObject, name: &str) -> Option<&'a LosslessString> {
    match object.get(&name.into()) {
        Some(JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

fn starts_as_data_uri(text: &LosslessString) -> bool {
    text.code_units().take(5).eq("data:".encode_utf16())
}

fn inline_part(object: &JsonObject) -> Option<usize> {
    let kind = string(object, "type")?.as_str()?;
    if !matches!(kind, "file" | "media") {
        return None;
    }
    string(object, "uri")
        .filter(|uri| starts_as_data_uri(uri))
        .or_else(|| string(object, "data"))
        .map(LosslessString::len)
}

fn streaming_input(object: &JsonObject) -> Option<&LosslessString> {
    string(object, "status")
        .filter(|status| status.as_str() == Some("streaming"))
        .and_then(|_| string(object, "input"))
}

fn inline_field(object: &JsonObject, name: &LosslessString) -> bool {
    match name.as_str() {
        Some("data") => string(object, "mime").is_some() || string(object, "mediaType").is_some(),
        Some("input") => streaming_input(object).is_some(),
        _ => false,
    }
}

fn collect(value: &JsonValue, inline: bool, next: &mut usize, found: &mut Vec<Candidate>) {
    let id = *next;
    *next += 1;
    match value {
        JsonValue::String(text) => found.push(Candidate {
            id,
            units: text.len(),
            inline: inline || starts_as_data_uri(text),
        }),
        JsonValue::Array(items) => items
            .iter()
            .for_each(|item| collect(item, false, next, found)),
        JsonValue::Object(object) => match inline_part(object) {
            Some(units) => found.push(Candidate {
                id,
                units,
                inline: true,
            }),
            None => object
                .iter()
                .for_each(|(name, item)| collect(item, inline_field(object, name), next, found)),
        },
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => {}
    }
}

fn note(removed_units: usize) -> String {
    let megabytes = (removed_units * 2).div_ceil(1024 * 1024);
    format!("[YCoding left out {megabytes} MB here: this message was too large to keep]")
}

fn cut(value: &mut JsonValue, kept: usize, chosen: &BTreeMap<usize, bool>, next: &mut usize) {
    let id = *next;
    *next += 1;
    match value {
        JsonValue::String(text) => match chosen.get(&id) {
            Some(true) => *text = note(text.len()).as_str().into(),
            Some(false) => *text = shortened(text, kept),
            None => {}
        },
        JsonValue::Array(items) => items
            .iter_mut()
            .for_each(|item| cut(item, kept, chosen, next)),
        JsonValue::Object(object) => {
            if let Some(units) = inline_part(object) {
                if chosen.contains_key(&id) {
                    let mut part = JsonObject::new();
                    part.insert("type".into(), JsonValue::String("text".into()));
                    part.insert(
                        "text".into(),
                        JsonValue::String(note(units).as_str().into()),
                    );
                    *object = part;
                }
                return;
            }
            let raw = streaming_input(object).cloned();
            let names = object
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>();
            for name in names {
                if let Some(item) = object.get_mut(&name) {
                    cut(item, kept, chosen, next);
                }
            }
            if let Some(note) = string(object, "input")
                .filter(|input| raw.as_ref().is_some_and(|raw| raw != *input))
                .and_then(LosslessString::as_str)
            {
                let input = format!(r#"{{"omitted":"{note}"}}"#);
                object.insert("input".into(), JsonValue::String(input.as_str().into()));
            }
        }
        _ => {}
    }
}

fn shortened(text: &LosslessString, kept: usize) -> LosslessString {
    let mut units = text.code_units().take(kept).collect::<Vec<_>>();
    if units
        .last()
        .is_some_and(|unit| (0xd800..0xdc00).contains(unit))
    {
        units.pop();
    }
    let line = format!("\n{}", note(text.len() - units.len()));
    units.extend(line.encode_utf16());
    LosslessString::from_utf16(units)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TableSpec, session::MessageTable, session::codec::Field};
    use ycoding_schema::parse_json;

    fn message(data: &str) -> Message {
        Message {
            id: "msg_older".into(),
            session_id: "s".into(),
            type_: "synthetic".into(),
            seq: 1,
            time_created: 1,
            time_updated: 1,
            data: parse_json(data).unwrap(),
        }
    }

    fn saved_by_an_older_version(message: &Message) -> Vec<u8> {
        let mut bytes = vec![1];
        message.id.encode(&mut bytes).unwrap();
        message.session_id.encode(&mut bytes).unwrap();
        message.type_.encode(&mut bytes).unwrap();
        message.seq.encode(&mut bytes).unwrap();
        message.time_created.encode(&mut bytes).unwrap();
        message.time_updated.encode(&mut bytes).unwrap();
        message.data.encode(&mut bytes).unwrap();
        bytes
    }

    fn text(value: &JsonValue) -> &LosslessString {
        let JsonValue::Object(object) = value else {
            panic!("not an object");
        };
        string(object, "text").unwrap()
    }

    #[test]
    fn a_record_an_older_version_saved_above_the_limit_reads_shortened() {
        let stored = message(&format!(r#"{{"text":"{}"}}"#, "a".repeat(70 * 1024 * 1024)));
        let read = MessageTable::decode(&saved_by_an_older_version(&stored)).unwrap();
        assert_eq!(read.id, stored.id);
        assert!(text(&read.data).len() < 600 * 1024);
    }

    #[test]
    fn many_long_texts_keep_less_than_a_mebibyte_each_so_the_record_still_fits() {
        let part = format!(r#""{}""#, "a".repeat(600 * 1024));
        let stored = message(&format!("[{}]", vec![part; 120].join(",")));
        let read = MessageTable::decode(&MessageTable::encode(&stored).unwrap()).unwrap();
        assert!(MessageTable::logical_size(&read).unwrap() < RECORD_BYTES / 2);
    }

    #[test]
    fn a_cut_never_splits_a_surrogate_pair() {
        let text: LosslessString = format!("a{}", "\u{1f600}".repeat(1000)).as_str().into();
        let cut = shortened(&text, 4);
        assert!(
            cut.to_utf8()
                .unwrap()
                .starts_with("a\u{1f600}\n[YCoding left out ")
        );
    }
}
