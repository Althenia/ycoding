use super::{key, projector, revert, store::Service};
use std::{fmt, ops::Bound};
use ycoding_schema::{ObjectEncoder, session, session_message, session_pending};
use ycoding_store::{
    Error as StoreError, IndexOrder, IndexQuery, KeyPart, Snapshot, Write,
    session::{Event, Message, MessageTable, NewEvent},
    tuple_key,
};

#[derive(Debug)]
pub enum Error {
    SessionNotFound,
    MessageNotFound,
    NotLatestReply,
    Revert(revert::Error),
    Store(StoreError),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SessionNotFound => formatter.write_str("Session not found"),
            Self::MessageNotFound => formatter.write_str("Assistant reply not found"),
            Self::NotLatestReply => {
                formatter.write_str("Only the latest settled reply can be regenerated")
            }
            Self::Revert(error) => error.fmt(formatter),
            Self::Store(error) => write!(formatter, "{error:?}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<StoreError> for Error {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<revert::Error> for Error {
    fn from(error: revert::Error) -> Self {
        Self::Revert(error)
    }
}

pub async fn rate(
    service: &Service,
    session_id: &session::Id,
    message_id: &session_message::Id,
    rating: Option<session_message::Rating>,
    now: i64,
) -> Result<(), Error> {
    if service.get(session_id)?.is_none() {
        return Err(Error::SessionNotFound);
    }
    let snapshot = service.client.snapshot()?;
    let reply = assistant(&snapshot, session_id, message_id)?.ok_or(Error::MessageNotFound)?;
    if reply.rating == rating {
        return Ok(());
    }
    service
        .publish(NewEvent {
            id: projector::random_event_id()?.as_lossless().clone(),
            aggregate_id: session_id.as_lossless().clone(),
            created: now,
            type_: "session.message.rated.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", session_id)
                .field("messageID", message_id)
                .optional("rating", &rating)
                .finish(),
        })
        .await?;
    Ok(())
}

pub(crate) fn apply_rated(
    tx: &mut Write<'_>,
    event: &Event,
    message_id: &session_message::Id,
    rating: Option<session_message::Rating>,
) -> Result<(), StoreError> {
    let row = tx
        .get::<MessageTable>(&key(message_id.as_lossless()))?
        .filter(|row| {
            row.session_id == event.aggregate_id && row.type_.as_str() == Some("assistant")
        })
        .ok_or(StoreError::Rejected(
            "rated message is not an assistant reply",
        ))?;
    let session_message::Info::Assistant(mut reply) = row.info()? else {
        return Err(StoreError::Rejected(
            "rated message is not an assistant reply",
        ));
    };
    reply.rating = rating;
    super::message_updater::update_message(tx, &row, &session_message::Info::Assistant(reply))
}

pub struct Regeneration {
    pub prompt: session_message::Id,
    pub data: session_pending::UserData,
}

pub async fn stage_regeneration(
    service: &Service,
    runs: &dyn revert::Runs,
    snapshots: &dyn revert::Snapshots,
    session_id: &session::Id,
    message_id: &session_message::Id,
    now: i64,
) -> Result<Regeneration, Error> {
    if service.get(session_id)?.is_none() {
        return Err(Error::SessionNotFound);
    }
    let snapshot = service.client.snapshot()?;
    let reply = assistant(&snapshot, session_id, message_id)?.ok_or(Error::MessageNotFound)?;
    let newest = latest(&snapshot, session_id, "assistant", None)?;
    let settled = reply.time.completed.is_some() && reply.retry.is_none();
    if !settled || newest.map(|row| row.id) != Some(message_id.as_lossless().clone()) {
        return Err(Error::NotLatestReply);
    }
    let seq = snapshot
        .get::<MessageTable>(&key(message_id.as_lossless()))?
        .map(|row| row.seq)
        .ok_or(Error::MessageNotFound)?;
    let session_message::Info::User(prompt) = latest(&snapshot, session_id, "user", Some(seq))?
        .ok_or(Error::MessageNotFound)?
        .info()?
    else {
        return Err(Error::MessageNotFound);
    };
    drop(snapshot);
    match revert::stage_idle(service, runs, snapshots, session_id, &prompt.id, true, now).await {
        Err(revert::Error::Unrestorable { .. } | revert::Error::NoSnapshot { .. }) => {
            revert::stage_idle(service, runs, snapshots, session_id, &prompt.id, false, now)
                .await?;
        }
        staged => {
            staged?;
        }
    }
    Ok(Regeneration {
        prompt: prompt.id,
        data: session_pending::UserData {
            text: prompt.text,
            files: prompt.files,
            agents: prompt.agents,
            metadata: prompt.metadata,
        },
    })
}

fn assistant(
    snapshot: &Snapshot,
    session_id: &session::Id,
    message_id: &session_message::Id,
) -> Result<Option<session_message::Assistant>, StoreError> {
    let Some(row) = snapshot
        .get::<MessageTable>(&key(message_id.as_lossless()))?
        .filter(|row| &row.session_id == session_id.as_lossless())
    else {
        return Ok(None);
    };
    Ok(match row.info()? {
        session_message::Info::Assistant(reply) => Some(*reply),
        _ => None,
    })
}

fn latest(
    snapshot: &Snapshot,
    session_id: &session::Id,
    kind: &str,
    before: Option<i64>,
) -> Result<Option<Message>, StoreError> {
    let kind = kind.into();
    let prefix = tuple_key(&[
        KeyPart::String(session_id.as_lossless()),
        KeyPart::String(&kind),
    ]);
    let upper = before.map(|seq| {
        tuple_key(&[
            KeyPart::String(session_id.as_lossless()),
            KeyPart::String(&kind),
            KeyPart::I64(seq),
        ])
    });
    Ok(snapshot
        .index_range_each::<MessageTable>(
            "session_message_session_type_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: upper
                    .as_ref()
                    .map_or(Bound::Unbounded, |upper| Bound::Excluded(upper.as_slice())),
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .into_iter()
        .next()
        .and_then(|(_, row)| row.ok()))
}
