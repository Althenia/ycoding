use prost::Message;
use ycoding_protocol::{
    decode_strict,
    domain_json::{self, Domain},
    v5,
};

#[test]
fn diagnostic_reasons_use_the_appended_escalation_field_without_other_judgments() {
    for (index, reason) in [
        "unavailable",
        "invalid-request",
        "provider-failed",
        "timeout",
        "input-too-large",
        "invalid-output",
        "refused",
        "truncated-output",
        "unsupported-output",
        "escalated",
        "low_confidence",
        "conflicting_grades",
    ]
    .iter()
    .enumerate()
    {
        let bytes = [0x20, (index + 1) as u8];
        let value = decode_strict::<v5::GuardrailEscalation>(&bytes).unwrap();
        assert_eq!(value.encode_to_vec(), bytes);
        assert_eq!(
            domain_json::decode("ycoding.v5.Guardrail_Escalation", &bytes).unwrap(),
            Domain::Object(vec![(
                "reason".encode_utf16().collect(),
                Domain::Text(reason.encode_utf16().collect())
            )]),
        );
    }
}

#[test]
fn review_reasons_keep_existing_numbers_and_append_failure_and_conflict_causes() {
    use v5::SessionReviewReason as Reason;

    let canonical = [
        (
            1,
            Reason::SessionreviewReasonDisabled,
            "SESSIONREVIEW_REASON_DISABLED",
        ),
        (
            2,
            Reason::SessionreviewReasonFreeText,
            "SESSIONREVIEW_REASON_FREE_TEXT",
        ),
        (
            3,
            Reason::SessionreviewReasonRefused,
            "SESSIONREVIEW_REASON_REFUSED",
        ),
        (
            4,
            Reason::SessionreviewReasonLowConfidence,
            "SESSIONREVIEW_REASON_LOW_CONFIDENCE",
        ),
        (
            5,
            Reason::SessionreviewReasonEscalated,
            "SESSIONREVIEW_REASON_ESCALATED",
        ),
        (
            6,
            Reason::SessionreviewReasonError,
            "SESSIONREVIEW_REASON_ERROR",
        ),
        (
            7,
            Reason::SessionreviewReasonTimeout,
            "SESSIONREVIEW_REASON_TIMEOUT",
        ),
        (
            8,
            Reason::SessionreviewReasonSleepEntry,
            "SESSIONREVIEW_REASON_SLEEP_ENTRY",
        ),
        (
            9,
            Reason::SessionreviewReasonRestart,
            "SESSIONREVIEW_REASON_RESTART",
        ),
        (
            10,
            Reason::SessionreviewReasonUnavailable,
            "SESSIONREVIEW_REASON_UNAVAILABLE",
        ),
        (
            11,
            Reason::SessionreviewReasonInvalidRequest,
            "SESSIONREVIEW_REASON_INVALID_REQUEST",
        ),
        (
            12,
            Reason::SessionreviewReasonProviderFailed,
            "SESSIONREVIEW_REASON_PROVIDER_FAILED",
        ),
        (
            13,
            Reason::SessionreviewReasonInputTooLarge,
            "SESSIONREVIEW_REASON_INPUT_TOO_LARGE",
        ),
        (
            14,
            Reason::SessionreviewReasonInvalidOutput,
            "SESSIONREVIEW_REASON_INVALID_OUTPUT",
        ),
        (
            15,
            Reason::SessionreviewReasonTruncatedOutput,
            "SESSIONREVIEW_REASON_TRUNCATED_OUTPUT",
        ),
        (
            16,
            Reason::SessionreviewReasonUnsupportedOutput,
            "SESSIONREVIEW_REASON_UNSUPPORTED_OUTPUT",
        ),
        (
            17,
            Reason::SessionreviewReasonConflictingGrades,
            "SESSIONREVIEW_REASON_CONFLICTING_GRADES",
        ),
        (
            18,
            Reason::SessionreviewReasonDeferEntry,
            "SESSIONREVIEW_REASON_DEFER_ENTRY",
        ),
    ];

    for (number, expected, proto_name) in canonical {
        assert_eq!(Reason::try_from(number), Ok(expected), "{number}");
        assert_eq!(i32::from(expected), number, "{number}");
        assert_eq!(expected.as_str_name(), proto_name, "{number}");
        assert_eq!(
            Reason::from_str_name(proto_name),
            Some(expected),
            "{number}"
        );
    }
    assert!(Reason::try_from(0).is_err());
    assert!(Reason::try_from(19).is_err());
    assert!(Reason::try_from(-1).is_err());
    assert!(Reason::try_from(i32::MIN).is_err());
}
