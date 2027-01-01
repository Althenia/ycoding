use super::publisher::Publisher;
use ycoding_ai::{llm, route::Transport};
use ycoding_schema::{LosslessString, session_message};

pub const MAX_RECOVERY_ATTEMPTS: u8 = 3;

pub const UNSETTLED_STEP_MESSAGE: &str = "Provider did not settle the step";

pub const INCOMPLETE_RESPONSE_MESSAGE: &str = "Provider did not complete the response";

pub const ANSWERLESS_AFTER_RECOVERY_MESSAGE: &str = "The model returned an empty response after 4 attempts. Check any tool results above before retrying; earlier actions may have completed.";

pub const RECOVERY_REQUEST: &str = "Give the response to the user's latest request now, in the format they asked for, including any requested structure such as JSON. Use only what the conversation and tool results above show: report unfinished or failed work as such and never present it as done. Do not call tools.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Empty,
    Truncated,
    Unsettled,
    MalformedOutput,
    MalformedToolCall,
    UnknownTool,
    ToolWithoutCall,
    UnknownFinish,
    ToolCallDuringRecovery,
}

pub fn backoff_ms(attempt: u8) -> u64 {
    match attempt {
        1 => 1_000,
        2 => 2_000,
        _ => 4_000,
    }
}

pub fn recovery_instruction(attempt: u8, problem: Option<Problem>) -> &'static str {
    if attempt >= MAX_RECOVERY_ATTEMPTS {
        return RECOVERY_REQUEST;
    }
    match problem {
        Some(Problem::Empty) => {
            "Your previous response was empty (no visible answer or tool call). Continue and respond to the user's latest request now, or call the needed tool."
        }
        Some(Problem::Truncated) => {
            "Your previous response hit the output token limit before finishing. Continue concisely and finish the response to the user's latest request."
        }
        Some(Problem::Unsettled) => {
            "Your previous response ended before settling: the provider did not settle it with a terminal completion event. Give a complete response to the user's latest request now."
        }
        Some(Problem::MalformedOutput) => {
            "Your previous response was malformed or unparsable. Give a valid, complete response to the user's latest request now."
        }
        Some(Problem::MalformedToolCall) => {
            "Your previous tool call was malformed and was not executed. Retry with valid JSON tool arguments or answer the user directly."
        }
        Some(Problem::UnknownTool) => {
            "Your previous response called an unknown tool that does not exist and was not executed. Call a listed tool or answer the user directly."
        }
        Some(Problem::ToolWithoutCall) => {
            "Your previous response signaled a tool call without emitting one. Emit a valid tool call or answer the user directly."
        }
        Some(Problem::UnknownFinish) => {
            "Your previous response did not confirm completion with a recognized finish reason. Give a complete response to the user's latest request now."
        }
        Some(Problem::ToolCallDuringRecovery) => RECOVERY_REQUEST,
        None => {
            "Your previous response did not complete cleanly. Respond to the user's latest request now."
        }
    }
}

pub fn exhausted_message(problem: Problem) -> &'static str {
    match problem {
        Problem::Empty => ANSWERLESS_AFTER_RECOVERY_MESSAGE,
        Problem::Truncated => {
            "The model kept hitting its output token limit after 4 attempts. Ask for a shorter response or choose a model with more output capacity. Check any tool results above before retrying; earlier actions may have completed."
        }
        Problem::Unsettled => {
            "The provider did not settle the response after 4 attempts. Check any tool results above before retrying; earlier actions may have completed."
        }
        Problem::MalformedOutput => {
            "The model returned malformed or unparsable output after 4 attempts. Check any tool results above before retrying; earlier actions may have completed."
        }
        Problem::MalformedToolCall => {
            "The model returned malformed tool call arguments after 4 attempts. No malformed tool was executed. Check any tool results above before retrying; earlier actions may have completed."
        }
        Problem::UnknownTool => {
            "The model called an unknown tool after 4 attempts. No unknown tool was executed. Check any tool results above before retrying; earlier actions may have completed."
        }
        Problem::ToolWithoutCall => {
            "The model signaled a tool call without emitting one after 4 attempts. Check any tool results above before retrying; earlier actions may have completed."
        }
        Problem::UnknownFinish => {
            "The provider did not confirm completion with a recognized finish reason after 4 attempts. Check any tool results above before retrying; earlier actions may have completed."
        }
        Problem::ToolCallDuringRecovery => {
            "The provider tried to call a tool while recovering the answer after 4 attempts. No local tool was run. Check any tool results above before retrying; earlier actions may have completed."
        }
    }
}

pub(super) fn classify(
    finish: Option<llm::FinishReason>,
    text: bool,
    malformed: bool,
    tool_input_error: bool,
    unknown_tool: bool,
    tool_without_call: bool,
    rejected_recovery_tool: bool,
) -> Option<Problem> {
    use llm::FinishReason;
    if malformed {
        return Some(Problem::MalformedOutput);
    }
    if tool_without_call {
        return Some(Problem::ToolWithoutCall);
    }
    if rejected_recovery_tool {
        return Some(Problem::ToolCallDuringRecovery);
    }
    if tool_input_error {
        return Some(Problem::MalformedToolCall);
    }
    if unknown_tool {
        return Some(Problem::UnknownTool);
    }
    match finish {
        None => Some(Problem::Unsettled),
        Some(FinishReason::Incomplete) => Some(Problem::Unsettled),
        Some(FinishReason::Length) => Some(Problem::Truncated),
        Some(FinishReason::Unknown) => Some(Problem::UnknownFinish),
        Some(_) if !text => Some(Problem::Empty),
        Some(_) => None,
    }
}

pub(super) fn can_retry_stream(request: &llm::Request, publisher: &Publisher) -> bool {
    !ycoding_ai::grok::is_route(&request.model.route.id)
        && !matches!(request.model.route.transport, Transport::Language(_))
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
    recovery_exhausted: bool,
    rejected_tool: bool,
    problem: Option<Problem>,
) -> Option<&'static str> {
    use llm::FinishReason;
    if recovery_exhausted && let Some(problem) = problem {
        return Some(exhausted_message(problem));
    }
    match finish {
        None => Some(UNSETTLED_STEP_MESSAGE),
        Some(FinishReason::Incomplete) => Some(INCOMPLETE_RESPONSE_MESSAGE),
        Some(FinishReason::Length) if !continuation => Some(
            "The provider reached its output limit before completing the answer. Ask for a shorter response or choose a model with more output capacity.",
        ),
        Some(FinishReason::Unknown) if text && !continuation => {
            Some("The provider did not confirm that the answer was complete.")
        }
        Some(_) if recovery_exhausted && rejected_tool => {
            Some(exhausted_message(Problem::ToolCallDuringRecovery))
        }
        Some(_) if recovery_exhausted && !text => Some(ANSWERLESS_AFTER_RECOVERY_MESSAGE),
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
