use super::{Failure, Invocation, convert, ids, v5};
use ycoding_core::{
    session::{pending, run_coordinator},
    ycoding_schema::{
        DomainDecode, JsonValue, LosslessString, schema::AbsolutePath, session, session_delivery,
        session_message, session_pending,
    },
    ycoding_store,
};

pub(super) async fn start(
    invocation: Invocation,
    request: v5::SessionTurnStartRequest,
) -> Result<v5::SessionTurnStartResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let session_key = convert::readable(id.as_lossless());
    let payload = request.payload;
    let directory = directory(&payload.directory)?;
    let request = input(id, payload.id, payload.text)?;
    let turn = convert::wire(request.id.as_lossless());
    let execution = invocation.core()?.execution;
    crate::dispatch::spawn_session_write(&session_key, async move {
        execution.admit_app_turn(request, directory, None).await
    })
    .await
    .await
    .map_err(unavailable)?
    .map_err(failure)?;
    Ok(v5::SessionTurnStartResult {
        data: v5::NativeTurnStartReceipt {
            turn_id: turn,
            status: v5::NativeTurnStartStatus::InProgress as i32,
        },
    })
}

pub(super) async fn steer(
    invocation: Invocation,
    request: v5::SessionTurnSteerRequest,
) -> Result<v5::SessionTurnSteerResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let session_key = convert::readable(id.as_lossless());
    let payload = request.payload;
    let expected = convert::identifier::<session_message::Id>(&payload.turn_id)?;
    let directory = directory(&payload.directory)?;
    let request = input(id, payload.id, payload.text)?;
    let execution = invocation.core()?.execution;
    crate::dispatch::spawn_session_write(&session_key, async move {
        execution
            .admit_app_turn(request, directory, Some(expected))
            .await
    })
    .await
    .await
    .map_err(unavailable)?
    .map_err(failure)?;
    Ok(v5::SessionTurnSteerResult {
        data: v5::NativeTurnReceipt {
            turn_id: payload.turn_id,
        },
    })
}

pub(super) async fn interrupt(
    invocation: Invocation,
    request: v5::SessionTurnInterruptRequest,
) -> Result<v5::SessionTurnInterruptResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let expected = convert::identifier::<session_message::Id>(&request.payload.turn_id)?;
    let directory = directory(&request.payload.directory)?;
    invocation
        .core()?
        .execution
        .interrupt_app_turn(&id, &directory, &expected)
        .await
        .map_err(failure)?;
    Ok(v5::SessionTurnInterruptResult { data: v5::Empty {} })
}

fn input(
    session_id: session::Id,
    id: Option<v5::LosslessString>,
    text: v5::LosslessString,
) -> Result<pending::Request, Failure> {
    let text = convert::domain(&text)?;
    if text
        .to_utf8()
        .map_err(|_| Failure::Invalid("Turn text must be UTF-8".into()))?
        .trim()
        .is_empty()
    {
        return Err(Failure::Invalid("Turn text cannot be empty".into()));
    }
    let event_id = ids::event_id().map_err(unavailable)?;
    let id = id
        .as_ref()
        .map(convert::identifier::<session_message::Id>)
        .transpose()?
        .unwrap_or_else(|| session_message::Id::from_event(&event_id));
    Ok(pending::Request {
        id,
        session_id,
        event_id,
        created: ids::now_millis(),
        input: session_pending::Message::User(session_pending::UserMessage {
            data: session_pending::UserData {
                text,
                files: None,
                agents: None,
                metadata: None,
            },
            delivery: session_delivery::Delivery::decode(&JsonValue::String("steer".into()))
                .map_err(|_| Failure::Unavailable("Turn delivery is unavailable".into()))?,
        }),
    })
}

fn directory(value: &v5::LosslessString) -> Result<LosslessString, Failure> {
    convert::identifier::<AbsolutePath>(value).map(|path| path.as_lossless().clone())
}

fn failure(error: run_coordinator::Error) -> Failure {
    match error {
        run_coordinator::Error::TurnConflict(message) => Failure::Conflict(message.into()),
        run_coordinator::Error::Store(error) => match error.as_ref() {
            ycoding_store::Error::Domain {
                kind: "input_identity" | "app_turn_conflict",
                message,
            } => Failure::Conflict((*message).into()),
            _ => unavailable(error),
        },
        run_coordinator::Error::Runner(error)
            if error.r#type.as_str() == Some("recovery_required") =>
        {
            Failure::Conflict("Session requires recovery before turn admission".into())
        }
        error => unavailable(error),
    }
}

fn unavailable<T>(_error: T) -> Failure {
    Failure::Unavailable("Session turn execution unavailable".into())
}
