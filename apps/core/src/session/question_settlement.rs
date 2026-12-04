//! Private question outcomes in the Session journal. No submitted answer text is retained.
use super::{key, projector, prompt_cache};
use crate::tools::policy::questions;
use ycoding_schema::{
    DomainEncode, JsonPath, LosslessString, ObjectDecoder, ObjectEncoder, question, session,
};
use ycoding_store::{
    Error, Snapshot, Write,
    resources::{Kv, KvTable},
    session::{Document, Event, EventTable, NewEvent},
};

pub(crate) const KIND: &str = "session.question.settled.1";
const PREFIX: &str = "evt_qsettle_";
pub(crate) const DIRTY: &str = "goal.question.pending/";

fn event_id(session: &session::Id, request: &question::Id) -> LosslessString {
    let identity = ycoding_schema::JsonValue::Array(vec![session.encode(), request.encode()]);
    format!(
        "{PREFIX}{}",
        prompt_cache::sha256(&prompt_cache::canonical_json(&identity))
    )
    .into()
}

pub(crate) fn lookup(
    snapshot: &Snapshot,
    session: &session::Id,
    request: &question::Id,
) -> Result<Option<Event>, Error> {
    snapshot.get::<EventTable>(&key(&event_id(session, request)))
}

pub(crate) fn append(
    tx: &mut Write<'_>,
    request: &question::Request,
    answered: bool,
) -> Result<(), Error> {
    let event = NewEvent {
        id: event_id(&request.session_id, &request.id),
        aggregate_id: request.session_id.as_lossless().clone(),
        type_: KIND.into(),
        created: chrono::Utc::now().timestamp_millis(),
        data: ObjectEncoder::new()
            .field("sessionID", &request.session_id)
            .field("requestID", &request.id)
            .field("fingerprint", &questions::fingerprint(request))
            .field("outcome", if answered { "answered" } else { "rejected" })
            .finish(),
    };
    let committed = projector::append(tx, &event)?;
    let name = pending_key(&request.session_id);
    if tx.get::<KvTable>(&key(&name))?.is_none() {
        KvTable::put(
            tx,
            &Kv {
                key: name,
                value: Document::new(
                    ObjectEncoder::new()
                        .field("sessionID", &request.session_id)
                        .field("first", committed.seq.to_string().as_str())
                        .finish(),
                )?,
                time_created: committed.created,
                time_updated: committed.created,
            },
        )?;
    }
    Ok(())
}

pub(crate) fn pending_key(member: &session::Id) -> LosslessString {
    format!(
        "{DIRTY}{}",
        prompt_cache::sha256(&prompt_cache::canonical_json(&member.encode()))
    )
    .into()
}

pub(crate) fn pending(row: &Kv) -> Result<(session::Id, i64), Error> {
    let path = JsonPath::default();
    let object = ObjectDecoder::new(row.value.value(), &path).map_err(projector::record_error)?;
    let member = object.field("sessionID").map_err(projector::record_error)?;
    let raw: LosslessString = object.field("first").map_err(projector::record_error)?;
    let seq = raw
        .as_str()
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|seq| *seq >= 0)
        .ok_or(Error::Rejected("invalid pending question checkpoint"))?;
    if row.key != pending_key(&member) {
        return Err(Error::Rejected("invalid pending question Session"));
    }
    Ok((member, seq))
}
