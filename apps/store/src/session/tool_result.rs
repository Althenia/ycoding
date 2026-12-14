use super::{Document, Event, EventTable, Message, MessageTable};
use crate::{
    Catalog, Error, TableSpec, Write,
    resources::{Kv, KvTable},
};
use std::any::{Any, TypeId};
use ycoding_schema::{JsonObject, JsonValue, LosslessString};

const MARKER: &str = "$derivedToolResult";

fn supported<T: TableSpec>(catalog: Catalog) -> bool {
    (TypeId::of::<T>() == TypeId::of::<EventTable>()
        || TypeId::of::<T>() == TypeId::of::<MessageTable>())
        && catalog.require::<KvTable>().is_ok()
}

fn receipt_key<T: TableSpec>(primary: &[u8]) -> LosslessString {
    use std::fmt::Write;
    let mut key = format!("tool-result:v1:{}:", T::NAME);
    for byte in primary {
        write!(&mut key, "{byte:02x}").expect("writing a String");
    }
    key.into()
}

fn object(v: &JsonValue) -> Option<&JsonObject> {
    if let JsonValue::Object(o) = v {
        Some(o)
    } else {
        None
    }
}
fn field<'a>(o: &'a JsonObject, k: &str) -> Option<&'a JsonValue> {
    o.get(&k.into())
}
fn named(o: &JsonObject, k: &str, name: &str) -> bool {
    matches!(field(o,k),Some(JsonValue::String(s)) if s.as_str() == Some(name))
}
fn canonical(o: &JsonObject) -> Option<&JsonValue> {
    let content = field(o, "content")?;
    let JsonValue::Array(items) = content else {
        return None;
    };
    match items.as_slice() {
        [] => field(o, "structured"),
        [item] if object(item).is_some_and(|item| named(item, "type", "text")) => {
            field(object(item)?, "text")
        }
        _ => Some(content),
    }
}
fn identical(a: &JsonValue, b: &JsonValue) -> bool {
    match (a, b) {
        (JsonValue::Number(a), JsonValue::Number(b)) => a.to_bits() == b.to_bits(),
        (JsonValue::Object(a), JsonValue::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|((ka, a), (kb, b))| ka == kb && identical(a, b))
        }
        (JsonValue::Array(a), JsonValue::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| identical(a, b))
        }
        _ => a == b,
    }
}
fn locations(data: &JsonValue, event: bool, matches: impl Fn(&JsonObject) -> bool) -> Vec<usize> {
    let Some(root) = object(data) else {
        return Vec::new();
    };
    if event {
        return matches(root).then_some(0).into_iter().collect();
    }
    let Some(JsonValue::Array(parts)) = field(root, "content") else {
        return Vec::new();
    };
    parts
        .iter()
        .enumerate()
        .filter_map(|(i, part)| {
            let part = object(part)?;
            let state = object(field(part, "state")?)?;
            (named(part, "type", "tool") && named(state, "status", "completed") && matches(state))
                .then_some(i)
        })
        .collect()
}
fn rewrite(
    data: &mut JsonValue,
    event: bool,
    indices: &[usize],
    expand: bool,
) -> Result<(), Error> {
    let invalid = || Error::Incompatible("invalid stored tool result reference");
    let JsonValue::Object(root) = data else {
        return Err(invalid());
    };
    for &index in indices {
        let state = if event {
            &mut *root
        } else {
            let Some(JsonValue::Array(parts)) = root.get_mut(&"content".into()) else {
                return Err(invalid());
            };
            let Some(JsonValue::Object(part)) = parts.get_mut(index) else {
                return Err(invalid());
            };
            let Some(JsonValue::Object(state)) = part.get_mut(&"state".into()) else {
                return Err(invalid());
            };
            state
        };
        let (from, to, value) = if expand {
            (
                MARKER,
                "result",
                canonical(state).ok_or_else(invalid)?.clone(),
            )
        } else {
            ("result", MARKER, JsonValue::Bool(true))
        };
        let mut next = JsonObject::new();
        for (key, item) in state.iter() {
            if key.as_str() == Some(from) {
                next.insert(to.into(), value.clone());
            } else {
                next.insert(key.clone(), item.clone());
            }
        }
        *state = next;
    }
    Ok(())
}

fn payload(record: &dyn Any) -> Option<(&JsonValue, bool, i64)> {
    if let Some(row) = record.downcast_ref::<Event>() {
        return (row.type_.as_str() == Some("session.tool.success.1")).then_some((
            &row.data,
            true,
            row.created,
        ));
    }
    let row = record.downcast_ref::<Message>()?;
    (row.type_.as_str() == Some("assistant")).then_some((&row.data, false, row.time_updated))
}

pub(crate) fn encode<T: TableSpec>(
    tx: &mut Write<'_>,
    record: &T::Record,
    key: &[u8],
) -> Result<Vec<u8>, Error> {
    if !supported::<T>(tx.catalog()) {
        return T::encode(record);
    }
    let Some((data, event, time)) = payload(record) else {
        return T::encode(record);
    };
    let indices = locations(data, event, |o| {
        field(o, MARKER).is_none()
            && field(o, "result")
                .zip(canonical(o))
                .is_some_and(|(a, b)| identical(a, b))
    });
    if indices.is_empty() {
        return T::encode(record);
    }
    let mut compact = data.clone();
    rewrite(&mut compact, event, &indices, false)?;
    let bytes = if let Some(row) = (record as &dyn Any).downcast_ref::<Event>() {
        EventTable::encode(&Event {
            data: compact,
            ..row.clone()
        })?
    } else {
        let row = (record as &dyn Any)
            .downcast_ref::<Message>()
            .ok_or(Error::Incompatible("invalid tool result row"))?;
        MessageTable::encode(&Message {
            data: compact,
            ..row.clone()
        })?
    };
    let receipt = Kv {
        key: receipt_key::<T>(key),
        value: Document::new(JsonValue::Array(
            indices
                .into_iter()
                .map(|i| JsonValue::Number(i as f64))
                .collect(),
        ))?,
        time_created: time,
        time_updated: time,
    };
    let explicit = T::encode(record)?;
    let overhead = KvTable::primary_key(&receipt).len() + KvTable::encode(&receipt)?.len();
    if explicit.len().saturating_sub(bytes.len()) <= overhead {
        return Ok(explicit);
    }
    KvTable::put(tx, &receipt)?;
    Ok(bytes)
}

pub(crate) fn remove<T: TableSpec>(
    tx: &mut Write<'_>,
    record: &T::Record,
    key: &[u8],
) -> Result<(), Error> {
    if supported::<T>(tx.catalog())
        && payload(record)
            .is_some_and(|(data, event, _)| !locations(data, event, marked).is_empty())
    {
        tx.delete::<KvTable>(&super::codec::key(&receipt_key::<T>(key)))?;
    }
    Ok(())
}
fn marked(o: &JsonObject) -> bool {
    field(o, MARKER) == Some(&JsonValue::Bool(true)) && field(o, "result").is_none()
}

pub(crate) fn read<T: TableSpec>(
    catalog: Catalog,
    mut record: T::Record,
    get: impl FnOnce(&[u8]) -> Result<Option<Kv>, Error>,
) -> Result<T::Record, Error> {
    if !supported::<T>(catalog) {
        return Ok(record);
    }
    let Some((data, event, time)) = payload(&record) else {
        return Ok(record);
    };
    let candidates = locations(data, event, marked);
    if candidates.is_empty() {
        return Ok(record);
    }
    let key = receipt_key::<T>(&T::primary_key(&record));
    let Some(receipt) = get(&super::codec::key(&key))? else {
        return Ok(record);
    };
    let invalid = || Error::Incompatible("invalid stored tool result receipt");
    if receipt.key != key || time != receipt.time_updated {
        return Err(invalid());
    }
    let JsonValue::Array(items) = receipt.value.value() else {
        return Err(invalid());
    };
    let mut indices = Vec::new();
    if items.is_empty() {
        return Err(invalid());
    }
    for item in items {
        let JsonValue::Number(n) = item else {
            return Err(invalid());
        };
        let i = *n as usize;
        if i as f64 != *n
            || indices.last().is_some_and(|last| *last >= i)
            || candidates.binary_search(&i).is_err()
        {
            return Err(invalid());
        }
        indices.push(i);
    }
    let any = &mut record as &mut dyn Any;
    let data = if event {
        &mut any.downcast_mut::<Event>().ok_or_else(invalid)?.data
    } else {
        &mut any.downcast_mut::<Message>().ok_or_else(invalid)?.data
    };
    rewrite(data, event, &indices, true)?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::super::{Event, EventTable, Message, MessageTable};
    use crate::resources::KvTable;
    use crate::{Catalog, Metadata, Options, Store, TableDeclaration, TableSpec};
    use redb::{ReadableTable, TableDefinition};
    use std::ops::Bound;
    use ycoding_schema::{DomainEncode, parse_json};

    #[test]
    fn event_replay_and_rollback_preserve_results_with_or_without_receipts() {
        use crate::session::{Append, NewEvent, Replay, SequenceTable, append};
        const LEGACY: Catalog = Catalog::new(
            1,
            &[
                TableDeclaration::of::<EventTable>(),
                TableDeclaration::of::<SequenceTable>(),
            ],
        );
        const CURRENT: Catalog = Catalog::new(
            1,
            &[
                TableDeclaration::of::<EventTable>(),
                TableDeclaration::of::<SequenceTable>(),
                TableDeclaration::of::<KvTable>(),
            ],
        );
        let varied = (0..6000).map(|i| i.to_string()).collect::<String>();
        for (catalog, text, compact) in [
            (LEGACY, varied.clone(), false),
            (CURRENT, varied, true),
            (CURRENT, "long output".repeat(400), false),
        ] {
            let store =
                Store::disposable(Options::core(), catalog, Metadata::new([1; 16], 1)).unwrap();
            let event=NewEvent{id:"evt_replay".into(),aggregate_id:"ses_one".into(),created:1,type_:"session.tool.success.1".into(),data:parse_json(&format!(r#"{{"structured":{{}},"content":[{{"type":"text","text":"{text}"}}],"result":"{text}"}}"#)).unwrap()};
            let expected = event.data.clone();
            let stored = store
                .submit(move |tx| {
                    let Append::Appended(row) = append(tx, &event, None)? else {
                        panic!("expected new event")
                    };
                    assert_eq!(
                        append(
                            tx,
                            &event,
                            Some(&Replay {
                                seq: 0,
                                owner_id: None,
                                strict_owner: true
                            })
                        )?,
                        Append::Replayed(row.clone())
                    );
                    Ok(row)
                })
                .unwrap()
                .wait()
                .unwrap();
            let pk = EventTable::primary_key(&stored);
            let key = pk.clone();
            let aborted = store
                .submit(move |tx| {
                    assert!(tx.delete::<EventTable>(&key)?);
                    Err::<(), _>(crate::Error::Rejected("test abort"))
                })
                .unwrap()
                .wait();
            assert!(matches!(aborted, Err(crate::Error::Rejected("test abort"))));
            let snapshot = store.snapshot().unwrap();
            assert_eq!(
                snapshot.get::<EventTable>(&pk).unwrap().unwrap().data,
                expected
            );
            assert_eq!(
                snapshot
                    .index_range::<EventTable>(
                        "event_aggregate_seq_idx",
                        crate::IndexQuery {
                            lower: Bound::Unbounded,
                            upper: Bound::Unbounded,
                            prefix: None,
                            after: None,
                            limit: 1,
                            order: crate::IndexOrder::Descending
                        }
                    )
                    .unwrap()[0]
                    .record
                    .data,
                expected
            );
            let raw_table = snapshot
                .read
                .open_table(TableDefinition::<&[u8], &[u8]>::new(EventTable::NAME))
                .unwrap();
            let raw = raw_table.get(pk.as_slice()).unwrap().unwrap();
            if catalog.require::<KvTable>().is_ok() {
                let key = super::receipt_key::<EventTable>(&pk);
                assert_eq!(
                    snapshot
                        .get::<KvTable>(&super::super::codec::key(&key))
                        .unwrap()
                        .is_some(),
                    compact
                );
            }
            if compact {
                assert!(raw.value().len() < EventTable::encode(&stored).unwrap().len());
            } else {
                assert_eq!(raw.value(), EventTable::encode(&stored).unwrap());
            }
        }
    }

    #[test]
    fn tool_results_round_trip_without_storing_a_second_payload() {
        const CATALOG: Catalog = Catalog::new(
            1,
            &[
                TableDeclaration::of::<EventTable>(),
                TableDeclaration::of::<MessageTable>(),
                TableDeclaration::of::<crate::resources::KvTable>(),
            ],
        );
        let store = Store::disposable(Options::core(), CATALOG, Metadata::new([1; 16], 1)).unwrap();
        let text = "x".repeat(4096);
        let single = format!(r#"[{{"type":"text","text":"{text}"}}]"#);
        let mixed = format!(
            r#"[{{"type":"text","text":"note"}},{{"type":"file","mime":"image/png","uri":"data:image/png;base64,{text}"}}]"#
        );
        let structured = format!(r#"{{"value":"{text}"}}"#);
        let mut sizes = Vec::new();
        for (index, (content, metadata, result, name, status)) in [
            (
                single.as_str(),
                "{}",
                Some(format!(r#""{text}""#)),
                "read",
                "completed",
            ),
            (
                mixed.as_str(),
                "{}",
                Some(mixed.clone()),
                "webfetch",
                "completed",
            ),
            (
                "[]",
                structured.as_str(),
                Some(structured.clone()),
                "read",
                "completed",
            ),
            (
                single.as_str(),
                "{}",
                Some(r#""distinct hook result""#.into()),
                "read",
                "completed",
            ),
            (
                single.as_str(),
                r#"{"toolCalls":[{"id":"inner","status":"completed"}]}"#,
                None,
                "execute",
                "completed",
            ),
            (
                "[]",
                "{}",
                Some(r#"{"remote":"failed"}"#.into()),
                "remote",
                "error",
            ),
            (single.as_str(), "{}", None, "read", "completed"),
            (
                r#"[{"type":"text","text":"q"}]"#,
                "{}",
                Some(r#""q""#.into()),
                "read",
                "completed",
            ),
            (
                single.as_str(),
                "{}",
                Some("null".into()),
                "read",
                "completed",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let extra = result.map_or(String::new(), |value| format!(r#", "result":{value}"#));
            let error = if status == "error" {
                r#", "error":{"type":"tool.execution","message":"failed"}"#
            } else {
                ""
            };
            let state = format!(
                r#"{{"status":"{status}","input":{{}},"content":{content},"structured":{metadata}{extra}{error}}}"#
            );
            let event = Event {
                id: format!("evt_{index}").into(), aggregate_id:"ses_one".into(), seq:index as i64, created:1,
                type_:if status == "error" {"session.tool.failed.1"} else {"session.tool.success.1"}.into(),
                data:parse_json(&format!(r#"{{"sessionID":"ses_one","assistantMessageID":"msg_{index}","callID":"c","executed":false,"structured":{metadata},"content":{content}{extra}{error}}}"#)).unwrap(),
            };
            let message = Message { id:format!("msg_{index}").into(), session_id:"ses_one".into(), type_:"assistant".into(), seq:index as i64, time_created:1, time_updated:1,
                data:parse_json(&format!(r#"{{"agent":"build","model":{{"providerID":"example","id":"test"}},"time":{{"created":1}},"content":[{{"type":"tool","id":"c","name":"{name}","time":{{"created":1}},"state":{state}}}]}}"#)).unwrap(),
            };
            let (e, m) = (event.clone(), message.clone());
            store
                .submit(move |tx| {
                    tx.put::<EventTable>(&e)?;
                    tx.put::<MessageTable>(&m)
                })
                .unwrap()
                .wait()
                .unwrap();
            let snapshot = store.snapshot().unwrap();
            let ek = EventTable::primary_key(&event);
            let mk = MessageTable::primary_key(&message);
            assert_eq!(snapshot.get::<EventTable>(&ek).unwrap().unwrap(), event);
            let read = snapshot.get::<MessageTable>(&mk).unwrap().unwrap();
            assert_eq!(
                read.info().unwrap().encode(),
                message.info().unwrap().encode()
            );
            assert_eq!(read, message);
            let size = |name, key: &[u8]| {
                snapshot
                    .read
                    .open_table(TableDefinition::<&[u8], &[u8]>::new(name))
                    .unwrap()
                    .get(key)
                    .unwrap()
                    .unwrap()
                    .value()
                    .len()
            };
            let total = |table, primary: &[u8], receipt: ycoding_schema::LosslessString| {
                let rk = super::super::codec::key(&receipt);
                let overhead = if snapshot.get::<KvTable>(&rk).unwrap().is_some() {
                    rk.len() + size(KvTable::NAME, &rk)
                } else {
                    0
                };
                size(table, primary) + primary.len() + overhead
            };
            let actual = [
                total(EventTable::NAME, &ek, super::receipt_key::<EventTable>(&ek)),
                total(
                    MessageTable::NAME,
                    &mk,
                    super::receipt_key::<MessageTable>(&mk),
                ),
            ];
            let full = [
                ek.len() + EventTable::encode(&event).unwrap().len(),
                mk.len() + MessageTable::encode(&message).unwrap().len(),
            ];
            if index < 3 {
                println!(
                    "shape {index}: event/message primary + receipt logical key/value bytes {actual:?}, uncompressed {full:?}"
                );
            }
            assert!(
                actual.iter().zip(&full).all(|(a, b)| a <= b),
                "storage grew: actual {actual:?} vs original {full:?}"
            );
            sizes.push(actual);
            let logical = crate::tuple_key(&[
                crate::KeyPart::String(&message.session_id),
                crate::KeyPart::I64(message.seq),
            ]);
            assert_eq!(
                snapshot
                    .index::<MessageTable>("session_message_session_seq_idx", &logical, None, 1)
                    .unwrap(),
                std::slice::from_ref(&message)
            );
            assert_eq!(
                snapshot
                    .scan::<EventTable>(Bound::Included(&ek), Bound::Included(&ek), 1)
                    .unwrap(),
                std::slice::from_ref(&event)
            );
            let replacement = Event {
                data: parse_json(r#"{"content":[],"structured":{},"$derivedToolResult":true}"#)
                    .unwrap(),
                ..event.clone()
            };
            let rk = super::super::codec::key(&super::receipt_key::<EventTable>(&ek));
            let rm = super::super::codec::key(&super::receipt_key::<MessageTable>(&mk));
            store
                .submit(move |tx| {
                    assert_eq!(tx.get::<EventTable>(&ek)?.unwrap(), event);
                    tx.put::<EventTable>(&replacement)?;
                    assert_eq!(tx.get::<EventTable>(&ek)?.unwrap(), replacement);
                    assert!(tx.delete::<MessageTable>(&mk)?);
                    assert!(tx.get::<KvTable>(&rk)?.is_none());
                    assert!(tx.get::<KvTable>(&rm)?.is_none());
                    Ok(())
                })
                .unwrap()
                .wait()
                .unwrap();
        }
        for (shape, size) in sizes[..3].iter().enumerate() {
            assert!(
                size.iter().all(|bytes| *bytes < 11000),
                "shape {shape}, event/message logical value bytes: {size:?}"
            );
        }
    }
}
