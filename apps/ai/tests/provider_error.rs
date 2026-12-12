use std::collections::BTreeMap;
use ycoding_ai::provider_error::{
    AuthenticationKind, Failure, HttpContext, Reason, classify, is_context_overflow,
    rate_limit_details, retry_after_ms,
};

#[test]
fn transient_status_and_overload_classification_preserve_permanent_reasons() {
    for (status, message, expected) in [
        (Some(408), "Request timeout", Reason::ProviderInternal),
        (Some(500), "Server failure", Reason::ProviderInternal),
        (Some(599), "Server failure", Reason::ProviderInternal),
        (Some(429), "Slow down", Reason::RateLimit),
        (None, "Overloaded", Reason::ProviderInternal),
        (None, "capacity overload", Reason::ProviderInternal),
        (Some(401), "overloaded", Reason::Authentication),
        (Some(400), "overloaded", Reason::InvalidRequest),
        (
            None,
            r#"{"error":{"code":"invalid_request_error","message":"overloaded"}}"#,
            Reason::InvalidRequest,
        ),
        (
            Some(429),
            r#"{"code":"insufficient_quota","message":"overloaded"}"#,
            Reason::QuotaExceeded,
        ),
    ] {
        let mut failure = Failure::message(message);
        failure.status = status;
        assert_eq!(classify(failure).reason, expected, "{status:?}: {message}");
    }
}

#[test]
fn ts_classification_vectors() {
    for message in [
        "tokens in request more than max tokens allowed",
        r#"{"error":{"type":"request_too_large","message":"Request exceeds the maximum size"}}"#,
        "Requested token count exceeds the model's maximum context length of 131072 tokens.",
        "Input length (265330) exceeds model's maximum context length (262144).",
        "Input length 131393 exceeds the maximum allowed input length of 131040 tokens.",
        "The input (516368 tokens) is longer than the model's context length (262144 tokens).",
        "Prompt has 5,958,968 tokens, but the configured context size is 256,000 tokens",
        "Too many tokens",
        "Token limit exceeded",
        "400 (no body)",
    ] {
        assert!(is_context_overflow(message), "{message}");
    }
    for message in [
        "Throttling error: Too many tokens, please wait before trying again.",
        "Rate limit exceeded, please retry after 30 seconds.",
        "Too many requests. Please slow down.",
    ] {
        assert!(!is_context_overflow(message));
    }
    for (message, expected) in [
        ("Request rate increased too quickly", Reason::RateLimit),
        (
            r#"{"code":"bad_request","error":{"code":"rate_limit_exceeded"}}"#,
            Reason::RateLimit,
        ),
        (r#"{"code":"resource_exhausted"}"#, Reason::ProviderInternal),
        (
            "server_error: An error occurred while processing your request.",
            Reason::ProviderInternal,
        ),
        (
            r#"{"code":"bad_request","error":{"code":"usage_not_included"}}"#,
            Reason::QuotaExceeded,
        ),
        (
            r#"{"code":"bad_request","error":{"type":"invalid_request_error"}}"#,
            Reason::InvalidRequest,
        ),
        (
            r#"{"error":{"message":"no_kv_space"}}"#,
            Reason::UnknownProvider,
        ),
        ("not-json", Reason::UnknownProvider),
        ("authentication_error: invalid", Reason::Authentication),
        ("permission_error: denied", Reason::Authentication),
        ("content policy violation", Reason::ContentPolicy),
    ] {
        assert_eq!(
            classify(Failure::message(message)).reason,
            expected,
            "{message}"
        );
    }
    let mut failure = Failure::message("too many tokens");
    failure.status = Some(503);
    assert_eq!(classify(failure).reason, Reason::ProviderInternal);
}

#[test]
fn rate_limit_scopes_and_retry_after() {
    let headers = BTreeMap::from([
        (
            "anthropic-ratelimit-unified-5h-remaining".into(),
            "0".into(),
        ),
        (
            "anthropic-ratelimit-unified-5h-reset".into(),
            "2026-07-25T18:00:00Z".into(),
        ),
        ("retry-after".into(), "90".into()),
    ]);
    assert_eq!(retry_after_ms(&headers, 0), Some(90_000.0));
    let mut failure = Failure::message("Provider reported rate_limit_error");
    failure.status = Some(429);
    failure.rate_limit = rate_limit_details(&headers, Some(90_000.0));
    assert_eq!(
        classify(failure).message,
        "Provider reported rate_limit_error (Claude subscription usage limit reached; retry after 90s; unified-5h resets at 2026-07-25T18:00:00Z)"
    );
    assert_eq!(
        retry_after_ms(
            &BTreeMap::from([("retry-after".into(), "Thu, 01 Jan 1970 00:00:10 GMT".into())]),
            1000
        ),
        Some(9000.0)
    );
    assert_eq!(retry_after_ms(&BTreeMap::new(), 0), None);
    assert!(rate_limit_details(&BTreeMap::new(), None).is_none());
}

#[test]
fn classification_matches_optional_separator_and_numeric_boundaries() {
    for (message, expected) in [
        ("contentpolicy violation", Reason::ContentPolicy),
        ("quotaexceeded", Reason::QuotaExceeded),
        ("insufficientquota", Reason::QuotaExceeded),
        ("too_manyrequests", Reason::RateLimit),
        ("rate\tlimit", Reason::RateLimit),
        ("server_error : failed", Reason::ProviderInternal),
    ] {
        let mut failure = Failure::message(message);
        if expected == Reason::QuotaExceeded {
            failure.status = Some(429);
        }
        assert_eq!(classify(failure).reason, expected, "{message}");
    }
    for message in [
        "exceeds unrelated limit of time; maximum context length (unknown)",
        "input (abc tokens) is longer than the model's context length (def tokens)",
        "maximum context length is 4 bytes",
        "too large for model with 4 kilograms",
    ] {
        assert!(!is_context_overflow(message), "{message}");
    }
    assert!(is_context_overflow("context_length exceeded"));
    assert!(is_context_overflow("context length_exceeded"));
}

#[test]
fn quota_spend_credit_auth_and_status_classification() {
    for code in [
        "insufficient_quota",
        "usage_not_included",
        "billing_error",
        "spend_limit_reached",
        "enforced_spend_limit_reached",
        "usage_limit_reached",
        "billing_hard_limit_reached",
        "credit_balance_exhausted",
        "credit_balance_too_low",
        "insufficient_credits",
        "payment_required",
        "organization_spend_limit_exceeded",
        "project_spend_limit_exceeded",
        "api_key_spend_limit_exceeded",
        "organization_usage_limit_exceeded",
        "hard_limit_reached",
    ] {
        let mut failure = Failure::message(&format!(
            r#"{{"error":{{"code":"{code}","message":"blocked"}}}}"#
        ));
        failure.status = Some(429);
        let error = classify(failure);
        assert_eq!(error.reason, Reason::QuotaExceeded, "{code}");
        assert_eq!(error.code.as_deref(), Some(code));
    }

    let mut anthropic_spend = Failure::message("Provider request failed with HTTP 400");
    anthropic_spend.status = Some(400);
    anthropic_spend.http = Some(HttpContext {
        method: "POST".into(),
        url: "https://api.anthropic.com/v1/messages".into(),
        request_headers: BTreeMap::new(),
        status: Some(400),
        response_headers: BTreeMap::new(),
        body: Some(
            r#"{"type":"error","error":{"type":"invalid_request_error","details":{"error_code":"enforced_spend_limit_reached"},"message":"Spend limit reached"}}"#
                .into(),
        ),
        body_truncated: false,
        request_id: None,
        rate_limit: None,
    });
    let error = classify(anthropic_spend);
    assert_eq!(error.reason, Reason::QuotaExceeded);
    assert_eq!(error.code.as_deref(), Some("enforced_spend_limit_reached"));

    let mut payment_required = Failure::message("Payment required");
    payment_required.status = Some(402);
    assert_eq!(classify(payment_required).reason, Reason::QuotaExceeded);

    for phrase in [
        r#"{"error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API."}}"#,
        r#"{"error":{"type":"invalid_request_error","message":"You're out of extra usage"}}"#,
    ] {
        let mut failure = Failure::message(phrase);
        failure.status = Some(400);
        assert_eq!(classify(failure).reason, Reason::QuotaExceeded, "{phrase}");
    }

    for code in [
        "invalid_api_key",
        "token_expired",
        "expired_api_key",
        "invalid_token",
        "invalid_grant",
        "account_deactivated",
        "unauthenticated",
    ] {
        let error = classify(Failure::message(&format!(
            r#"{{"error":{{"status":"{code}","message":"auth failed"}}}}"#
        )));
        assert_eq!(error.reason, Reason::Authentication, "{code}");
        assert_eq!(
            error.authentication_kind,
            Some(AuthenticationKind::Invalid),
            "{code}"
        );
    }

    let perm = classify(Failure::message(
        r#"{"error":{"status":"PERMISSION_DENIED","message":"Access denied"}}"#,
    ));
    assert_eq!(perm.reason, Reason::Authentication);
    assert_eq!(
        perm.authentication_kind,
        Some(AuthenticationKind::InsufficientPermissions)
    );
    assert_eq!(perm.code.as_deref(), Some("permission_denied"));

    let mut gone = Failure::message("Model retired");
    gone.status = Some(410);
    assert_eq!(classify(gone).reason, Reason::InvalidRequest);

    for code in ["model_not_found", "not_found_error", "not_found"] {
        let error = classify(Failure::message(&format!(
            r#"{{"error":{{"status":"{code}","message":"missing"}}}}"#
        )));
        assert_eq!(error.reason, Reason::InvalidRequest, "{code}");
    }

    assert_eq!(
        classify(Failure::message(r#"{"error":{"code":"slow_down"}}"#)).reason,
        Reason::RateLimit
    );
    assert_eq!(
        classify(Failure::message(r#"{"error":{"type":"timeout_error"}}"#)).reason,
        Reason::ProviderInternal
    );
}

#[test]
fn gemini_resource_exhausted_distinguishes_rate_limit_quota_and_internal() {
    let mut rpm = Failure::message("Provider request failed with HTTP 429");
    rpm.status = Some(429);
    rpm.http = Some(HttpContext {
        method: "POST".into(),
        url: "https://generativelanguage.googleapis.com/v1beta/models/gemini:streamGenerateContent"
            .into(),
        request_headers: BTreeMap::new(),
        status: Some(429),
        response_headers: BTreeMap::new(),
        body: Some(
            r#"{"error":{"code":429,"message":"Quota exceeded for quota metric 'Generate Content API requests per minute'","status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":"GenerateRequestsPerMinutePerProjectPerModel"}]},{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"42s"}]}}"#
                .into(),
        ),
        body_truncated: false,
        request_id: None,
        rate_limit: None,
    });
    let error = classify(rpm);
    assert_eq!(error.reason, Reason::RateLimit);
    assert_eq!(error.code.as_deref(), Some("resource_exhausted"));
    assert_eq!(error.retry_after_ms, Some(42_000.0));

    for body in [
        r#"{"error":{"code":429,"message":"Quota exceeded","status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":"GenerateRequestsPerDayPerProjectPerModel"}]}]}}"#,
        r#"{"error":{"code":429,"message":"Quota exceeded, limit: 0 for free tier","status":"RESOURCE_EXHAUSTED"}}"#,
        r#"{"error":{"code":429,"message":"Reached today's daily quota","status":"RESOURCE_EXHAUSTED"}}"#,
        r#"{"error":{"code":429,"message":"Check your billing account","status":"RESOURCE_EXHAUSTED"}}"#,
    ] {
        let mut failure = Failure::message(body);
        failure.status = Some(429);
        assert_eq!(classify(failure).reason, Reason::QuotaExceeded, "{body}");
    }

    let mut unavailable = Failure::message(
        r#"{"error":{"code":503,"message":"Service unavailable","status":"UNAVAILABLE"}}"#,
    );
    unavailable.status = Some(503);
    assert_eq!(classify(unavailable).reason, Reason::ProviderInternal);

    let mut internal_exhausted = Failure::message(
        r#"{"error":{"code":500,"message":"Internal resource exhausted","status":"RESOURCE_EXHAUSTED"}}"#,
    );
    internal_exhausted.status = Some(500);
    assert_eq!(
        classify(internal_exhausted).reason,
        Reason::ProviderInternal
    );
}

#[test]
fn should_retry_header_and_reset_window_fallbacks() {
    for (header, expected) in [("true", Some(true)), ("false", Some(false)), ("", None)] {
        let mut headers = BTreeMap::new();
        if !header.is_empty() {
            headers.insert("X-Should-Retry".into(), header.into());
        }
        let mut failure = Failure::message("rate limit");
        failure.status = Some(429);
        failure.http = Some(HttpContext {
            method: "POST".into(),
            url: "https://api.openai.com/v1/responses".into(),
            request_headers: BTreeMap::new(),
            status: Some(429),
            response_headers: headers,
            body: None,
            body_truncated: false,
            request_id: None,
            rate_limit: None,
        });
        assert_eq!(classify(failure).should_retry, expected, "{header}");
    }

    assert_eq!(
        retry_after_ms(
            &BTreeMap::from([
                ("retry-after-ms".into(), "   ".into()),
                ("retry-after".into(), "15".into()),
            ]),
            0
        ),
        Some(15_000.0)
    );
    assert_eq!(
        retry_after_ms(
            &BTreeMap::from([("retry-after".into(), "1970-01-01T00:00:10+00:00".into())]),
            1_000
        ),
        Some(9_000.0)
    );
    assert_eq!(
        retry_after_ms(
            &BTreeMap::from([("retry-after".into(), "1970-01-01T02:00:10+02:00".into())]),
            1_000
        ),
        Some(9_000.0)
    );
    assert_eq!(
        retry_after_ms(
            &BTreeMap::from([
                (
                    "anthropic-ratelimit-unified-5h-status".into(),
                    "rejected".into()
                ),
                ("anthropic-ratelimit-unified-5h-reset".into(), "100".into()),
            ]),
            40_000
        ),
        Some(60_000.0)
    );
    assert_eq!(
        retry_after_ms(
            &BTreeMap::from([
                ("anthropic-ratelimit-requests-remaining".into(), "0".into()),
                (
                    "anthropic-ratelimit-requests-reset".into(),
                    "1970-01-01T00:01:00+00:00".into()
                ),
            ]),
            15_000
        ),
        Some(45_000.0)
    );
    assert_eq!(
        retry_after_ms(
            &BTreeMap::from([
                ("anthropic-ratelimit-requests-remaining".into(), "5".into()),
                ("anthropic-ratelimit-requests-reset".into(), "100".into()),
            ]),
            40_000
        ),
        None
    );
    for (duration, expected) in [
        ("6m0s", 360_000.0),
        ("1h2m3s", 3_723_000.0),
        ("250ms", 250.0),
        ("1.5s", 1_500.0),
    ] {
        assert_eq!(
            retry_after_ms(
                &BTreeMap::from([("x-ratelimit-reset-requests".into(), duration.into())]),
                0
            ),
            Some(expected),
            "{duration}"
        );
    }
    assert_eq!(
        retry_after_ms(
            &BTreeMap::from([
                ("x-ratelimit-remaining-requests".into(), "10".into()),
                ("x-ratelimit-reset-requests".into(), "1s".into()),
                ("x-ratelimit-remaining-tokens".into(), "0".into()),
                ("x-ratelimit-reset-tokens".into(), "6m0s".into()),
            ]),
            0
        ),
        Some(360_000.0)
    );

    let mut body_resets =
        Failure::message(r#"{"error":{"code":"rate_limit_exceeded","resets_in_seconds":30}}"#);
    body_resets.status = Some(429);
    assert_eq!(classify(body_resets).retry_after_ms, Some(30_000.0));

    let mut body_delay = Failure::message(
        r#"{"error":{"status":"RESOURCE_EXHAUSTED","message":"per minute limit","details":[{"retryDelay":"1.5s"}]}}"#,
    );
    body_delay.status = Some(429);
    assert_eq!(classify(body_delay).retry_after_ms, Some(1_500.0));
}

#[test]
fn exhausted_project_tokens_contribute_to_reset_without_overriding_retry_after() {
    let mut headers = BTreeMap::from([
        ("x-ratelimit-remaining-project-tokens".into(), "0".into()),
        ("x-ratelimit-reset-project-tokens".into(), "6m0s".into()),
    ]);
    assert_eq!(retry_after_ms(&headers, 0), Some(360_000.0));
    headers.insert("x-ratelimit-remaining-tokens".into(), "0".into());
    headers.insert("x-ratelimit-reset-tokens".into(), "3s".into());
    assert_eq!(retry_after_ms(&headers, 0), Some(360_000.0));
    headers.insert("x-ratelimit-remaining-project-tokens".into(), "100".into());
    assert_eq!(retry_after_ms(&headers, 0), Some(3000.0));
    headers.insert("retry-after".into(), "56".into());
    assert_eq!(retry_after_ms(&headers, 0), Some(56_000.0));
}
