use ycoding_ai::llm::FinishReason;
use ycoding_core::session::runner::{
    react::{Basis, Decision, MAX_RECOVERY_ATTEMPTS, Observation, Verdict, evaluate},
    unfinished_ending::{self, Problem},
};

fn verdict(decision: Decision, basis: Basis) -> Verdict {
    Verdict { decision, basis }
}

fn observation(
    finish: Option<FinishReason>,
    text: bool,
    tools: bool,
    recovery_attempts: u8,
) -> Observation {
    Observation {
        finish,
        assistant_text: text,
        continuation: tools,
        recovery_attempts,
    }
}

#[test]
fn tool_results_continue_the_loop_even_when_the_step_was_silent() {
    for recovery_blocked in [false, true] {
        for text in [false, true] {
            assert_eq!(
                evaluate(
                    &observation(Some(FinishReason::ToolCalls), text, true, 0),
                    recovery_blocked
                ),
                verdict(Decision::Continue, Basis::ToolResults)
            );
        }
    }
    assert_eq!(
        evaluate(&observation(None, false, true, 1), false),
        verdict(Decision::Continue, Basis::ToolResults)
    );
}

#[test]
fn a_silent_settled_step_recovers_three_times_then_completes() {
    for attempts in 0..MAX_RECOVERY_ATTEMPTS {
        assert_eq!(
            evaluate(
                &observation(Some(FinishReason::Stop), false, false, attempts),
                false
            ),
            verdict(Decision::Recover, Basis::Silent)
        );
    }
    assert_eq!(
        evaluate(
            &observation(
                Some(FinishReason::Stop),
                false,
                false,
                MAX_RECOVERY_ATTEMPTS
            ),
            false
        ),
        verdict(Decision::Complete, Basis::Silent)
    );
    assert_eq!(
        evaluate(
            &observation(Some(FinishReason::Stop), false, false, 0),
            true
        ),
        verdict(Decision::Complete, Basis::Silent)
    );
}

#[test]
fn truncation_recovers_three_times_even_after_visible_text() {
    assert_eq!(
        evaluate(
            &observation(Some(FinishReason::Stop), true, false, 0),
            false
        ),
        verdict(Decision::Complete, Basis::Answered)
    );
    for text in [false, true] {
        for attempts in 0..MAX_RECOVERY_ATTEMPTS {
            assert_eq!(
                evaluate(
                    &observation(Some(FinishReason::Length), text, false, attempts),
                    false
                ),
                verdict(Decision::Recover, Basis::Truncated)
            );
        }
        assert_eq!(
            evaluate(
                &observation(
                    Some(FinishReason::Length),
                    text,
                    false,
                    MAX_RECOVERY_ATTEMPTS
                ),
                false
            ),
            verdict(Decision::Complete, Basis::Truncated)
        );
    }
}

#[test]
fn an_unsettled_step_recovers_three_times_then_completes() {
    for finish in [
        None,
        Some(FinishReason::Incomplete),
        Some(FinishReason::Unknown),
    ] {
        for attempts in 0..MAX_RECOVERY_ATTEMPTS {
            assert_eq!(
                evaluate(&observation(finish, true, false, attempts), false),
                verdict(Decision::Recover, Basis::Unsettled)
            );
        }
        assert_eq!(
            evaluate(
                &observation(finish, true, false, MAX_RECOVERY_ATTEMPTS),
                false
            ),
            verdict(Decision::Complete, Basis::Unsettled)
        );
        assert_eq!(
            evaluate(&observation(finish, true, false, 0), true),
            verdict(Decision::Complete, Basis::Unsettled)
        );
    }
}

#[test]
fn recovery_backoff_instructions_and_exhausted_messages_follow_contract() {
    assert_eq!(unfinished_ending::MAX_RECOVERY_ATTEMPTS, 3);
    assert_eq!(unfinished_ending::backoff_ms(1), 1_000);
    assert_eq!(unfinished_ending::backoff_ms(2), 2_000);
    assert_eq!(unfinished_ending::backoff_ms(3), 4_000);

    let problems = [
        (Problem::Empty, "empty"),
        (Problem::Truncated, "limit"),
        (Problem::Unsettled, "settle"),
        (Problem::MalformedOutput, "malformed"),
        (Problem::MalformedToolCall, "tool call"),
        (Problem::UnknownTool, "unknown tool"),
        (Problem::ToolWithoutCall, "tool call"),
        (Problem::UnknownFinish, "finish"),
    ];
    for (problem, keyword) in problems {
        for attempt in [1, 2] {
            let instruction = unfinished_ending::recovery_instruction(attempt, Some(problem));
            assert!(
                !instruction.contains("Do not call tools."),
                "attempt {attempt} for {problem:?} must keep tools"
            );
            assert!(
                instruction.to_ascii_lowercase().contains(keyword),
                "attempt {attempt} for {problem:?} must name {keyword}: {instruction}"
            );
        }
        assert_eq!(
            unfinished_ending::recovery_instruction(3, Some(problem)),
            unfinished_ending::RECOVERY_REQUEST
        );
        let exhausted = unfinished_ending::exhausted_message(problem);
        assert!(
            exhausted.to_ascii_lowercase().contains(keyword),
            "exhausted message for {problem:?} must name {keyword}: {exhausted}"
        );
        assert!(
            exhausted.contains("earlier actions may have completed"),
            "exhausted message for {problem:?} must warn about earlier tool actions: {exhausted}"
        );
    }
    let tool_recovery = unfinished_ending::exhausted_message(Problem::ToolCallDuringRecovery);
    assert!(tool_recovery.contains("earlier actions may have completed"));
}
