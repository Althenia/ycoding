use crate::{
    convert,
    dispatch::{Failure, Invocation},
    locations::LocationServices,
};
use ycoding_core::tools::policy::questions::Error;
use ycoding_core::ycoding_schema::{question, session_id::SessionId};
use ycoding_protocol::v5;

pub async fn list(
    invocation: Invocation,
    request: v5::SessionQuestionListRequest,
) -> Result<v5::SessionQuestionListResult, Failure> {
    let session = invocation.session(&request.params.session_id)?;
    let (_, services) = invocation.core()?.locations.session_async(&session).await?;
    Ok(v5::SessionQuestionListResult {
        data: v5::SessionQuestionListResultData {
            items: invocation
                .core()?
                .locations
                .policy_sets(&services.info)
                .iter()
                .flat_map(|services| services.questions.list())
                .filter(|pending| pending.session_id == session)
                .map(|request| wire(&request))
                .collect::<Result<_, _>>()?,
        },
    })
}

pub async fn request_list(
    invocation: Invocation,
    request: v5::QuestionRequestListRequest,
) -> Result<v5::QuestionRequestListResult, Failure> {
    let info = invocation
        .location_info_async(request.query.location.as_ref())
        .await?;
    Ok(v5::QuestionRequestListResult {
        location: convert::location_info(&info),
        data: v5::QuestionRequestListResultData {
            items: invocation
                .core()?
                .locations
                .policy_sets(&info)
                .iter()
                .flat_map(|services| services.questions.list())
                .map(|request| wire(&request))
                .collect::<Result<_, _>>()?,
        },
    })
}

pub async fn reply(
    invocation: Invocation,
    request: v5::SessionQuestionReplyRequest,
) -> Result<v5::SessionQuestionReplyResult, Failure> {
    let session = invocation.session(&request.params.session_id)?;
    let (_, services) = invocation.core()?.locations.session_async(&session).await?;
    let services = pending_owner(&invocation, &services, &session, &request.params.request_id)?;
    let id = convert::identifier::<question::Id>(&request.params.request_id)?;
    let answers = request
        .payload
        .answers
        .items
        .iter()
        .map(|answer| answer.items.iter().map(convert::domain).collect())
        .collect::<Result<_, _>>()?;
    if invocation.mcp.is_some() {
        services
            .questions
            .settle_delegated_for_session(&session, &id, Some(answers))
    } else {
        services
            .questions
            .settle_for_session(&session, &id, Some(answers))
    }
    .map_err(|error| failure(error, &request.params.request_id))?;
    Ok(v5::SessionQuestionReplyResult { data: v5::Empty {} })
}

pub async fn reject(
    invocation: Invocation,
    request: v5::SessionQuestionRejectRequest,
) -> Result<v5::SessionQuestionRejectResult, Failure> {
    let session = invocation.session(&request.params.session_id)?;
    let (_, services) = invocation.core()?.locations.session_async(&session).await?;
    let services = pending_owner(&invocation, &services, &session, &request.params.request_id)?;
    let id = convert::identifier::<question::Id>(&request.params.request_id)?;
    if invocation.mcp.is_some() {
        services
            .questions
            .settle_delegated_for_session(&session, &id, None)
    } else {
        services.questions.settle_for_session(&session, &id, None)
    }
    .map_err(|error| failure(error, &request.params.request_id))?;
    Ok(v5::SessionQuestionRejectResult { data: v5::Empty {} })
}

fn pending_owner(
    invocation: &Invocation,
    services: &LocationServices,
    session: &SessionId,
    requested: &v5::LosslessString,
) -> Result<std::sync::Arc<crate::locations::ServiceSet>, Failure> {
    let id = convert::identifier::<question::Id>(requested)?;
    invocation
        .core()?
        .locations
        .policy_sets(&services.info)
        .into_iter()
        .find(|services| {
            services
                .questions
                .list()
                .iter()
                .any(|request| request.id == id && &request.session_id == session)
        })
        .ok_or_else(|| missing(requested))
}

pub(crate) fn wire(request: &question::Request) -> Result<v5::QuestionRequest, Failure> {
    Ok(v5::QuestionRequest {
        id: convert::identity(&request.id)?,
        session_id: convert::wire(request.session_id.as_lossless()),
        questions: v5::QuestionRequestQuestions {
            items: request
                .questions
                .iter()
                .map(|info| v5::QuestionInfo {
                    question: convert::wire(&info.question),
                    header: convert::wire(&info.header),
                    options: v5::QuestionInfoOptions {
                        items: info
                            .options
                            .iter()
                            .map(|option| v5::QuestionOption {
                                label: convert::wire(&option.label),
                                description: convert::wire(&option.description),
                            })
                            .collect(),
                    },
                    multiple: info.multiple,
                    custom: info.custom,
                })
                .collect(),
        },
        tool: request.tool.as_ref().map(|tool| v5::QuestionTool {
            message_id: convert::wire(&tool.message_id),
            call_id: convert::wire(&tool.call_id),
        }),
        assessment: None,
    })
}

fn failure(error: Error, id: &v5::LosslessString) -> Failure {
    match error {
        Error::NotFound => missing(id),
        _ => Failure::Unavailable("Question service unavailable".into()),
    }
}

fn missing(id: &v5::LosslessString) -> Failure {
    Failure::QuestionNotFound(
        convert::domain(id)
            .map(|id| convert::readable(&id))
            .unwrap_or_default(),
    )
}
