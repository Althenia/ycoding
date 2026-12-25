use super::{Error, Service};
use std::collections::BTreeMap;
use ycoding_ai::llm;
use ycoding_schema::{
    DomainEncode, JsonObject, JsonValue, LosslessString, session, stringify_json,
};
use ycoding_store::{Snapshot, resources, session::Document};

pub(super) type Notes = BTreeMap<i64, String>;

pub(in crate::session) fn notes_key(session: &LosslessString) -> LosslessString {
    format!("session-guidance:{}", stringify_json(&session.encode())).into()
}

pub(super) fn read(
    snapshot: &Snapshot,
    session: &session::Id,
) -> Result<Notes, ycoding_store::Error> {
    Ok(
        resources::get_kv(snapshot, &notes_key(session.as_lossless()))?
            .and_then(|document| serde_json::from_str(&stringify_json(document.value())).ok())
            .unwrap_or_default(),
    )
}

pub(super) async fn write(
    store: &Service,
    session: &session::Id,
    notes: &Notes,
    now: i64,
) -> Result<(), Error> {
    let key = notes_key(session.as_lossless());
    let mut fields = JsonObject::new();
    for (anchor, text) in notes {
        fields.insert(
            anchor.to_string().into(),
            JsonValue::String(text.as_str().into()),
        );
    }
    let document = Document::new(JsonValue::Object(fields))?;
    store
        .client
        .submit(move |tx| resources::set_kv(tx, &key, &document, now))?
        .await?;
    Ok(())
}

pub(super) fn position(
    messages: &[llm::Message],
    anchor: i64,
    sequences: &BTreeMap<LosslessString, i64>,
    recall_after: impl Fn(&LosslessString) -> Option<i64>,
) -> usize {
    messages
        .iter()
        .position(|message| {
            message.id.as_ref().is_some_and(|id| {
                sequences.get(id).is_some_and(|seq| *seq > anchor)
                    || recall_after(id).is_some_and(|seq| seq >= anchor)
            })
        })
        .unwrap_or(messages.len())
}
