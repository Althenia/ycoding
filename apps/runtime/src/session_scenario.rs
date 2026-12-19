use crate::{
    convert,
    dispatch::{Failure, Invocation},
    handlers::store_failure,
    ids,
};
use ycoding_core::session::scenario::{self, Action, Entry, Outcome};
use ycoding_core::ycoding_schema::session_message;
use ycoding_protocol::v5;

const ACTIONS: [(i32, Action); 3] = [(1, Action::Save), (2, Action::Fork), (3, Action::Restore)];

fn wire_entry(entry: &Entry) -> v5::SessionScenarioEntry {
    v5::SessionScenarioEntry {
        id: convert::wire(&entry.id),
        action: ACTIONS
            .iter()
            .find(|(_, action)| entry.action.as_str() == Some(action.name()))
            .map_or(1, |(number, _)| *number),
        from: entry.from.as_ref().map(convert::wire),
        label: convert::wire(&entry.label),
        revision: entry.revision,
        content: convert::wire(&entry.content),
        created: entry.created as f64,
    }
}

pub async fn save(
    invocation: Invocation,
    request: v5::SessionScenarioSaveRequest,
) -> Result<v5::SessionScenarioSaveResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let payload = request.payload;
    let message = convert::identifier::<session_message::Id>(&payload.message_id)?;
    let action = ACTIONS
        .iter()
        .find(|(number, _)| *number == payload.action)
        .map(|(_, action)| *action)
        .ok_or_else(|| Failure::Invalid("unknown scenario action".into()))?;
    let outcome = core
        .sessions
        .save_scenario(
            &id,
            scenario::Request {
                message: message.clone(),
                part: payload.part,
                block: convert::domain(&payload.block_id)?,
                id: convert::domain(&payload.scenario_id)?,
                action,
                from: payload.from.as_ref().map(convert::domain).transpose()?,
                label: convert::domain(&payload.label)?,
                revision: payload.revision,
                content: payload.content.as_ref().map(convert::domain).transpose()?,
                expected_head: payload.expected_head,
            },
            ids::now_millis(),
        )
        .await
        .map_err(|error| store_failure(error, &id))?;
    match outcome {
        Outcome::Saved {
            entry,
            head,
            current,
        } => Ok(v5::SessionScenarioSaveResult {
            data: v5::SessionScenarioSaveResultData {
                entry: wire_entry(&entry),
                head,
                current: current.as_ref().map(convert::wire),
            },
        }),
        Outcome::MessageNotFound => Err(Failure::MessageNotFound {
            session: convert::readable(id.as_lossless()),
            message: convert::readable(message.as_lossless()),
        }),
        Outcome::Conflict(reason) => Err(Failure::Conflict(reason)),
        Outcome::Count => Err(Failure::Invalid("scenario limit: count".into())),
        Outcome::Bytes => Err(Failure::Invalid("scenario limit: bytes".into())),
        Outcome::Invalid(reason) => Err(Failure::Invalid(reason.into())),
    }
}

pub async fn list(
    invocation: Invocation,
    request: v5::SessionScenarioListRequest,
) -> Result<v5::SessionScenarioListResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let message = request
        .query
        .message_id
        .as_ref()
        .map(convert::domain)
        .transpose()?;
    let limit = request.query.limit.map_or(scenario::MAX_BLOCKS, |limit| {
        (limit as usize).min(scenario::MAX_BLOCKS)
    });
    let (blocks, truncated) = core
        .sessions
        .scenarios(&id, message.as_ref(), limit)
        .await
        .map_err(|error| store_failure(error, &id))?;
    Ok(v5::SessionScenarioListResult {
        data: v5::SessionScenarioListResultData {
            blocks: blocks
                .iter()
                .map(|block| v5::SessionScenarioBlock {
                    message_id: convert::wire(&block.message),
                    part: block.part,
                    block_id: convert::wire(&block.block),
                    head: block.head,
                    current: block.current.as_ref().map(convert::wire),
                    entries: block.entries.iter().map(wire_entry).collect(),
                })
                .collect(),
            truncated,
        },
    })
}
