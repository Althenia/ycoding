use crate::{
    convert,
    dispatch::{Failure, Invocation},
    ids, message, session_revert,
};
use ycoding_core::session::{pending, reply};
use ycoding_core::ycoding_schema::{
    DomainDecode, JsonValue, session, session_delivery, session_message, session_pending,
};
use ycoding_protocol::v5;

pub async fn rate(
    invocation: Invocation,
    request: v5::SessionMessageRateRequest,
) -> Result<v5::SessionMessageRateResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let message = convert::identifier::<session_message::Id>(&request.payload.message_id)?;
    let rating = match request.payload.rating {
        None => None,
        Some(1) => Some(session_message::Rating::Up),
        Some(2) => Some(session_message::Rating::Down),
        Some(_) => return Err(Failure::Invalid("unknown rating".into())),
    };
    reply::rate(&core.sessions, &id, &message, rating, ids::now_millis())
        .await
        .map_err(|error| failure(error, &id, &message))?;
    Ok(v5::SessionMessageRateResult { data: v5::Empty {} })
}

pub async fn regenerate(
    invocation: Invocation,
    request: v5::SessionRegenerateRequest,
) -> Result<v5::SessionRegenerateResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let message = convert::identifier::<session_message::Id>(&request.payload.message_id)?;
    let (info, services) = core.locations.session_async(&id).await?;
    let sessions = core.sessions.clone();
    let execution = core.execution;
    let staged = {
        let id = id.clone();
        let message = message.clone();
        ycoding_core::exec::spawn_blocking(move || {
            let snapshots = services.snapshots(&info);
            let runtime = ycoding_core::exec::build_runtime()?;
            Ok::<_, std::io::Error>(runtime.block_on(reply::stage_regeneration(
                &sessions,
                execution,
                &snapshots,
                &id,
                &message,
                ids::now_millis(),
            )))
        })
        .await
        .map_err(|_| Failure::Unavailable("Session regenerate unavailable".into()))?
        .map_err(|_| Failure::Unavailable("Session regenerate unavailable".into()))?
    };
    let regeneration = staged.map_err(|error| failure(error, &id, &message))?;
    let event_id =
        ids::event_id().map_err(|_| Failure::Unavailable("event ID generation failed".into()))?;
    let admitted = core
        .execution
        .prompt(
            pending::Request {
                id: session_message::Id::from_event(&event_id),
                session_id: id,
                input: session_pending::Message::User(session_pending::UserMessage {
                    data: regeneration.data,
                    delivery: session_delivery::Delivery::decode(&JsonValue::String(
                        "steer".into(),
                    ))
                    .map_err(|_| Failure::Invalid("invalid delivery".into()))?,
                }),
                event_id,
                created: ids::now_millis(),
            },
            None,
        )
        .await
        .map_err(crate::handlers::prompt_failure)?;
    Ok(v5::SessionRegenerateResult {
        data: message::admission_receipt(&admitted)
            .map_err(|_| Failure::Unavailable("admitted input is not representable".into()))?,
    })
}

fn failure(error: reply::Error, id: &session::Id, message: &session_message::Id) -> Failure {
    match error {
        reply::Error::SessionNotFound => {
            Failure::SessionNotFound(convert::readable(id.as_lossless()))
        }
        reply::Error::MessageNotFound => Failure::MessageNotFound {
            session: convert::readable(id.as_lossless()),
            message: convert::readable(message.as_lossless()),
        },
        reply::Error::NotLatestReply => {
            Failure::Conflict("Only the latest settled reply can be regenerated".into())
        }
        reply::Error::Revert(error) => session_revert::failure(error, id),
        reply::Error::Store(_) => Failure::Unavailable("Session store unavailable".into()),
    }
}
