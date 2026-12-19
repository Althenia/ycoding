use super::publisher::Publisher;
use ycoding_ai::{llm, route::Transport};
use ycoding_schema::{LosslessString, session_message};

pub const UNSETTLED_STEP_MESSAGE: &str = "Provider did not settle the step";

pub const INCOMPLETE_RESPONSE_MESSAGE: &str = "Provider did not complete the response";

pub const ANSWERLESS_AFTER_RECOVERY_MESSAGE: &str = "I couldn’t produce a final answer after two attempts. Check any tool results above before retrying; earlier actions may have completed.";

pub(super) const RECOVERY_REQUEST: &str = "Give the response to the user's latest request now, in the format they asked for, including any requested structure such as JSON. Use only what the conversation and tool results above show: report unfinished or failed work as such and never present it as done. Do not call tools.";

pub(super) fn can_retry_stream(request: &llm::Request, publisher: &Publisher) -> bool {
    !matches!(request.model.route.transport, Transport::Language(_))
        && (request.tool_choice == Some(llm::ToolChoice::None)
            || request.tools.iter().all(|tool| tool.native.is_none()))
        && !publisher.continuation
        && !publisher.has_unsettled_provider_tool()
        && !publisher.has_tool_call()
}

pub(super) fn step_error(
    finish: Option<llm::FinishReason>,
    text: bool,
    continuation: bool,
    recovery: bool,
    rejected_tool: bool,
) -> Option<&'static str> {
    use llm::FinishReason;
    match finish {
        None => Some(UNSETTLED_STEP_MESSAGE),
        Some(FinishReason::Incomplete) => Some(INCOMPLETE_RESPONSE_MESSAGE),
        Some(FinishReason::Length) if !continuation => Some(
            "The provider reached its output limit before completing the answer. Ask for a shorter response or choose a model with more output capacity.",
        ),
        Some(FinishReason::Unknown) if text && !continuation => {
            Some("The provider did not confirm that the answer was complete.")
        }
        Some(_) if recovery && rejected_tool => Some(
            "The provider tried to call a tool while recovering the answer. No local tool was run.",
        ),
        Some(_) if recovery && !text => Some(ANSWERLESS_AFTER_RECOVERY_MESSAGE),
        Some(_) => None,
    }
}

pub fn excerpt_text(assistant: &session_message::Assistant) -> LosslessString {
    if let Some(error) = &assistant.error {
        return error.message.clone();
    }
    crate::instructions::join(
        &assistant
            .content
            .iter()
            .filter_map(|part| match part {
                session_message::AssistantContent::Text(part) => Some(part.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        "",
    )
}

#[cfg(test)]
mod tests {
    use super::excerpt_text;
    use ycoding_schema::{DomainDecode, parse_json, session_message};

    #[test]
    fn excerpt_reports_the_error_message_instead_of_partial_text() {
        let assistant = |error: Option<&str>| {
            let error = match error {
                Some(message) => format!(
                    r#","finish":"error","error":{{"type":"provider.invalid-output","message":"{message}"}}"#
                ),
                None => String::new(),
            };
            let session_message::Info::Assistant(assistant) = session_message::Info::decode(
                &parse_json(&format!(
                    r#"{{"type":"assistant","id":"msg_one","agent":"build","model":{{"providerID":"openai","id":"test"}},"time":{{"created":1,"completed":2}},"content":[{{"type":"text","text":"Partial "}},{{"type":"reasoning","text":"hidden"}},{{"type":"text","text":"text"}}]{error}}}"#
                ))
                .unwrap(),
            )
            .unwrap() else {
                panic!()
            };
            (*assistant).clone()
        };
        assert_eq!(
            excerpt_text(&assistant(Some("Provider did not settle the step"))).as_str(),
            Some("Provider did not settle the step")
        );
        assert_eq!(
            excerpt_text(&assistant(None)).as_str(),
            Some("Partial text")
        );
    }
}
