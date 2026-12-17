use super::{Authority, Error, Reservation, Source, Value, now};
use crate::{
    platform::computer::Future,
    session::{execution::Execution, pending::Request, prompt_cache::sha256},
};
use std::sync::Arc;
use ycoding_schema::{event, session, session_delivery, session_message, session_pending};

pub(super) type Submit = fn(Request) -> Future<'static, Result<(), Error>>;

pub(super) fn submit(input: Request) -> Future<'static, Result<(), Error>> {
    Box::pin(async move {
        Execution::global()
            .ok_or(Error("unavailable"))?
            .prompt(input, None)
            .await
            .map_err(|_| Error("admission_failed"))?;
        Ok(())
    })
}

pub async fn steer(
    authority: &Arc<Authority>,
    session: &str,
    generation: &str,
    request: &str,
    instruction: &str,
    source: Source,
) -> Result<Value, Error> {
    begin(
        authority,
        session,
        generation,
        request,
        instruction,
        source,
        submit,
    )
    .await
}

pub(super) fn begin(
    authority: &Arc<Authority>,
    session: &str,
    generation: &str,
    request: &str,
    instruction: &str,
    source: Source,
    admit: Submit,
) -> Future<'static, Result<Value, Error>> {
    let reservation = authority.reserve_steer(session, generation, request, instruction, source);
    let authority = authority.clone();
    let session = session.to_owned();
    let generation = generation.to_owned();
    let request = request.to_owned();
    let instruction = instruction.to_owned();
    Box::pin(async move {
        if let Reservation::Committed(view) = reservation? {
            return Ok(view);
        }
        let digest = sha256(&format!("{session}\0{generation}\0{request}"));
        let message = format!("msg_live_{digest}");
        let result = async {
            let input = Request {
                id: session_message::Id::new(message.clone()).map_err(|_| Error("invalid"))?,
                session_id: session::Id::new(session.as_str()).map_err(|_| Error("invalid"))?,
                input: session_pending::Message::User(session_pending::UserMessage {
                    data: session_pending::UserData {
                        text: instruction.into(),
                        files: None,
                        agents: None,
                        metadata: None,
                    },
                    delivery: session_delivery::Delivery::Steer,
                }),
                event_id: event::Id::new(format!("evt_live_{digest}"))
                    .map_err(|_| Error("invalid"))?,
                created: now() as i64,
            };
            admit(input).await
        }
        .await;
        if let Err(error) = result {
            authority.release_steer(&session, &generation, &request);
            return Err(error);
        }
        authority.commit_steer(&session, &generation, &request, &message)
    })
}
