use crate::{
    convert, cursor,
    dispatch::{Failure, Invocation},
};
use ycoding_core::session::orchestration::{Error, LocalAction, Service, retirement};
use ycoding_core::ycoding_schema::{
    domain::Json,
    session, session_message,
    session_orchestration::{ListAnchor, QuestionId, Task},
};
use ycoding_protocol::v5;

const DEFAULT_LIMIT: usize = 10;

fn local_control(invocation: &Invocation) -> bool {
    !invocation.remote
        && !invocation.older_peer
        && invocation.mcp.is_none()
        && invocation.external.is_none()
}

fn project_task(
    task: &Task,
    detail: &retirement::Detail,
    preview: bool,
) -> Result<v5::SessionOrchestrationTask, Failure> {
    let mut wire = convert::task(task).map_err(|_| unrepresentable())?;
    wire.run = detail.run;
    wire.run_started_at = detail.run_started_at;
    wire.retirement = preview.then(|| v5::SessionSubagentRetirement {
        eligible: detail.protected.is_none(),
        reason: detail.protected.map(convert::text),
    });
    Ok(wire)
}

pub(crate) async fn task_reply(
    orchestration: &Service,
    task: &Task,
    preview_for: Option<&Invocation>,
) -> Result<v5::SessionOrchestrationTask, Failure> {
    let preview = preview_for.is_some_and(local_control);
    let details = orchestration
        .list_details(&task.parent_id, std::slice::from_ref(task), preview)
        .await
        .map_err(failure)?;
    let [detail] = details.as_slice() else {
        return Err(unrepresentable());
    };
    project_task(task, detail, preview)
}

pub async fn list(
    invocation: Invocation,
    request: v5::SessionSubagentListRequest,
) -> Result<v5::SessionSubagentListResult, Failure> {
    let core = invocation.core()?;
    let parent = invocation.session(&request.params.parent_id)?;
    let anchor = request
        .query
        .cursor
        .as_ref()
        .map(|value| {
            convert::domain(value)?
                .to_utf8()
                .map_err(|_| Failure::InvalidCursor("Invalid cursor".into()))
                .and_then(|value| cursor::decode_subagent(&parent, &value))
        })
        .transpose()?;
    let orchestration = &core.orchestration;
    let limit = request
        .query
        .limit
        .map_or(DEFAULT_LIMIT, |limit| limit as usize);
    let page = orchestration
        .page_staged_async(&parent, Some(limit), anchor.as_ref())
        .await
        .map_err(failure)?;
    let count = |value: ycoding_core::ycoding_schema::schema::NonNegativeInt| value.get() as u64;
    let link = |anchor: &ListAnchor| convert::text(&cursor::encode_subagent(&parent, anchor));
    let preview = local_control(&invocation);
    let details = orchestration
        .list_details(&parent, &page.data, preview)
        .await
        .map_err(failure)?;
    let items = page
        .data
        .iter()
        .zip(&details)
        .map(|(task, detail)| project_task(task, detail, preview))
        .collect::<Result<_, Failure>>()?;
    Ok(v5::SessionSubagentListResult {
        data: v5::SessionOrchestrationPage {
            data: v5::SessionOrchestrationPageData { items },
            summary: v5::SessionOrchestrationSummary {
                total: count(page.summary.total),
                active: count(page.summary.active),
                running: count(page.summary.running),
                waiting: count(page.summary.waiting),
                paused: page.summary.paused.map(count),
                failed: page.summary.failed.map(count),
            },
            cursor: v5::SessionOrchestrationPageCursor {
                previous: page.previous.as_ref().map(link),
                next: page.next.as_ref().map(link),
            },
        },
    })
}

pub async fn control(
    invocation: Invocation,
    request: v5::SessionSubagentControlRequest,
) -> Result<v5::SessionSubagentControlResult, Failure> {
    use v5::SessionSubagentControlAction as Action;

    if !local_control(&invocation) {
        return Err(Failure::Forbidden(
            "Controlling a task run requires a matching local client".into(),
        ));
    }
    let parent = invocation.session(&request.params.parent_id)?;
    let child = convert::identifier(&request.params.child_id)?;
    let action = match (
        Action::try_from(request.payload.action),
        request.payload.text,
        request.payload.message_id,
    ) {
        (Ok(Action::Pause), None, None) => LocalAction::Pause,
        (Ok(Action::Resume), None, None) => LocalAction::Resume,
        (Ok(Action::Steer), Some(text), Some(id)) => LocalAction::Steer {
            message_id: convert::identifier(&id)?,
            text: convert::domain(&text)?
                .to_utf8()
                .map_err(|_| Failure::Invalid("Steering text is not valid UTF-8".into()))?,
        },
        (Ok(Action::Retry), None, None) => LocalAction::Retry,
        _ => {
            return Err(Failure::Invalid(
                "Only Steer requires text and a message ID".into(),
            ));
        }
    };
    let (task, detail) = invocation
        .core()?
        .orchestration
        .control(
            &parent,
            &child,
            request.params.expected_run,
            request.params.expected_revision,
            action,
        )
        .await
        .map_err(failure)?;
    Ok(v5::SessionSubagentControlResult {
        data: project_task(&task, &detail, false)?,
    })
}

pub async fn remove_finished(
    invocation: Invocation,
    request: v5::SessionSubagentRemoveFinishedRequest,
) -> Result<v5::SessionSubagentRemoveFinishedResult, Failure> {
    use retirement::Outcome;
    use v5::SessionSubagentRemovalStatus as Status;

    if !local_control(&invocation) {
        return Err(Failure::Forbidden(
            "Removing finished agents requires a matching local client".into(),
        ));
    }
    let parent = invocation.session(&request.params.session_id)?;
    let command = convert::domain(&request.params.command_id)?;
    let targets = request
        .payload
        .targets
        .iter()
        .map(|target| {
            Ok(retirement::Target {
                child_id: convert::identifier(&target.child_id)?,
                revision: target.revision,
                run: target.run,
            })
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    let receipt = invocation
        .core()?
        .orchestration
        .remove_finished(&parent, &command, targets, request.payload.receipt_only)
        .await
        .map_err(failure)?;
    let results = request
        .payload
        .targets
        .into_iter()
        .zip(receipt.outcomes)
        .map(|(target, outcome)| {
            let (status, reason) = match outcome {
                Outcome::Removed => (Status::Removed, None),
                Outcome::AlreadyRemoved => (Status::AlreadyRemoved, None),
                Outcome::Refused(reason) => (Status::Refused, Some(convert::text(reason))),
            };
            v5::SessionSubagentRemovalOutcome {
                child_id: target.child_id,
                revision: target.revision,
                run: target.run,
                status: status as i32,
                reason,
            }
        })
        .collect();
    Ok(v5::SessionSubagentRemoveFinishedResult {
        data: v5::SessionSubagentRemovalReceipt {
            command_id: request.params.command_id,
            replayed: receipt.replayed,
            results,
        },
    })
}

pub async fn message(
    invocation: Invocation,
    request: v5::SessionSubagentMessageRequest,
) -> Result<v5::SessionSubagentMessageResult, Failure> {
    let core = invocation.core()?;
    let parent = invocation.session(&request.params.parent_id)?;
    let child = convert::identifier::<session::Id>(&request.params.child_id)?;
    let message_id = convert::identifier::<session_message::Id>(&request.payload.message_id)?;
    let delivery = match v5::SessionSubagentMessageDelivery::try_from(request.payload.delivery) {
        Ok(v5::SessionSubagentMessageDelivery::SessionsubagentmessageDeliveryQueue) => "queue",
        Ok(v5::SessionSubagentMessageDelivery::SessionsubagentmessageDeliverySteer) => "steer",
        Err(_) => return Err(Failure::Invalid("invalid delivery".into())),
    };
    let text = convert::domain(&request.payload.text)?
        .to_utf8()
        .map_err(|_| Failure::Invalid("message text is not valid UTF-8".into()))?;
    let task = core
        .orchestration
        .send_expected(
            &parent,
            &child,
            &message_id,
            &text,
            delivery,
            &ycoding_core::session::usage_attribution::Attribution::Unset,
            request.payload.expected_run,
        )
        .await
        .map_err(failure)?;
    Ok(v5::SessionSubagentMessageResult {
        data: task_reply(&core.orchestration, &task, None).await?,
    })
}

pub async fn answer(
    invocation: Invocation,
    request: v5::SessionSubagentAnswerRequest,
) -> Result<v5::SessionSubagentAnswerResult, Failure> {
    let core = invocation.core()?;
    let parent = invocation.session(&request.params.parent_id)?;
    let child = convert::identifier::<session::Id>(&request.params.child_id)?;
    let question = QuestionId(convert::domain(&request.params.question_id)?);
    let text = request
        .payload
        .text
        .as_ref()
        .map(|text| {
            convert::domain(text)?
                .to_utf8()
                .map_err(|_| Failure::Invalid("answer text is not valid UTF-8".into()))
        })
        .transpose()?;
    let data = request
        .payload
        .data
        .as_ref()
        .map(|value| {
            Json::new(convert::value_to_json(value)?)
                .map_err(|_| Failure::Invalid("invalid answer data".into()))
        })
        .transpose()?;
    let task = core
        .orchestration
        .answer(&parent, &child, &question, text.as_deref(), data)
        .await
        .map_err(failure)?;
    Ok(v5::SessionSubagentAnswerResult {
        data: task_reply(&core.orchestration, &task, None).await?,
    })
}

pub async fn cancel(
    invocation: Invocation,
    request: v5::SessionSubagentCancelRequest,
) -> Result<v5::SessionSubagentCancelResult, Failure> {
    let core = invocation.core()?;
    let parent = invocation.session(&request.params.parent_id)?;
    let child = convert::identifier::<session::Id>(&request.params.child_id)?;
    let task = core
        .orchestration
        .cancel_expected(&parent, &child, request.params.expected_run)
        .await
        .map_err(failure)?;
    Ok(v5::SessionSubagentCancelResult {
        data: task_reply(&core.orchestration, &task, None).await?,
    })
}

pub async fn resume(
    invocation: Invocation,
    request: v5::SessionSubagentResumeRequest,
) -> Result<v5::SessionSubagentResumeResult, Failure> {
    let core = invocation.core()?;
    let parent = invocation.session(&request.params.parent_id)?;
    let child = convert::identifier::<session::Id>(&request.params.child_id)?;
    let task = core
        .orchestration
        .resume(&parent, &child)
        .await
        .map_err(failure)?;
    Ok(v5::SessionSubagentResumeResult {
        data: task_reply(&core.orchestration, &task, None).await?,
    })
}

pub(crate) fn failure(error: Error) -> Failure {
    match error {
        Error::SessionNotFound(id) | Error::TaskNotFound(id) => {
            Failure::SessionNotFound(convert::readable(id.as_lossless()))
        }
        Error::NotFound { child_id, .. } => {
            Failure::SessionNotFound(convert::readable(child_id.as_lossless()))
        }
        Error::Forbidden {
            parent_id,
            child_id,
        } => Failure::Forbidden(format!(
            "Session {} is not a direct managed child of {}",
            convert::readable(child_id.as_lossless()),
            convert::readable(parent_id.as_lossless())
        )),
        Error::QuestionNotFound { question_id, .. } => {
            Failure::QuestionNotFound(convert::readable(&question_id.0))
        }
        Error::Conflict(message) => Failure::Conflict(message),
        Error::InvalidRequest(message) => Failure::Invalid(message),
        Error::DepthLimit(limit) => {
            Failure::Invalid(format!("Subagent depth limit reached ({limit})"))
        }
        Error::Store(_) | Error::Execution(_) | Error::Cancelled => {
            Failure::Unavailable("Session orchestration unavailable".into())
        }
        Error::ModelBlocked(blocked) => Failure::ModelSwitchBlocked(blocked),
        error => Failure::Invalid(error.to_string()),
    }
}

fn unrepresentable() -> Failure {
    Failure::Unavailable("stored task is not representable on the wire".into())
}

#[cfg(test)]
mod tests {
    use super::{Error, Failure, failure};

    #[test]
    fn cancelled_orchestration_uses_the_declared_unavailable_result() {
        assert_eq!(
            failure(Error::Cancelled),
            Failure::Unavailable("Session orchestration unavailable".into())
        );
    }
}
