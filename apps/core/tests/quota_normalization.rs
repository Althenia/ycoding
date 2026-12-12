use ycoding_core::resources::model::quota::{
    normalize_claude, normalize_codex, normalize_openrouter, normalize_organization,
};
use ycoding_schema::{parse_json, provider};

#[test]
fn claude_scoped_lanes_cents_and_reset_preserve_unknown_values() {
    let snapshot = normalize_claude(provider::Id("anthropic".into()),"Claude",100,&parse_json(r#"{"five_hour":{"utilization":0,"resets_at":1767225600},"seven_day":null,"extra_usage":{"is_enabled":true,"monthly_limit":1000},"limits":[{"kind":"weekly_scoped","scope":{"model":{"display_name":"Sonnet"}},"percent":20}]}"#).unwrap()).unwrap();
    assert_eq!(snapshot.source, "provider_internal_api".into());
    assert_eq!(snapshot.windows[0].used, Some(0.0));
    assert_eq!(snapshot.windows[0].reset_at.unwrap().get(), 1767225600000);
    assert_eq!(snapshot.windows[1].used, None);
    assert_eq!(snapshot.windows[1].limit, Some(10.0));
    assert_eq!(snapshot.windows[2].label, "Sonnet weekly".into());
    assert_eq!(snapshot.windows[0].period_seconds.unwrap().get(), 18_000);
    assert_eq!(snapshot.windows[1].period_seconds, None);
    assert_eq!(snapshot.windows[2].period_seconds.unwrap().get(), 604_800);
}

#[test]
fn openrouter_limits_credits_and_balance_are_distinct_and_zero_credit_total_has_only_balance() {
    let result = normalize_openrouter(provider::Id("openrouter".into()),"OpenRouter",100,&parse_json(r#"{"data":{"is_free_tier":true,"limit":20,"limit_remaining":5,"usage_daily":0,"usage_weekly":2,"usage_monthly":3}}"#).unwrap(),Some(&parse_json(r#"{"data":{"total_credits":100,"total_usage":120}}"#).unwrap())).unwrap();
    assert_eq!(result.label, "OpenRouter · Free tier".into());
    assert_eq!(result.windows.len(), 6);
    assert_eq!(result.windows[0].used, Some(15.0));
    assert_eq!(result.windows[4].remaining, Some(0.0));
    assert_eq!(result.windows[5].remaining, Some(0.0));
    let zero = normalize_openrouter(
        provider::Id("openrouter".into()),
        "OpenRouter",
        100,
        &parse_json(r#"{"data":{"limit":0}}"#).unwrap(),
        Some(&parse_json(r#"{"data":{"total_credits":0,"total_usage":0}}"#).unwrap()),
    )
    .unwrap();
    assert_eq!(zero.windows.len(), 1);
    assert_eq!(zero.windows[0].id, "balance".into());
    assert!(
        normalize_openrouter(
            provider::Id("openrouter".into()),
            "OpenRouter",
            100,
            &parse_json(r#"{"data":{}}"#).unwrap(),
            Some(&parse_json(r#"{"data":{"total_credits":1}}"#).unwrap())
        )
        .is_err()
    );
}

#[test]
fn codex_named_windows_and_missing_usage_are_not_zero() {
    let snapshot = normalize_codex(provider::Id("openai".into()),"Codex",100,&parse_json(r#"{"rate_limits":{"plan_type":"pro","primary_window":{"used_percent":0,"limit_window_seconds":18000,"reset_at":1767225600},"secondary_window":{}},"rate_limits_by_limit_id":{"codex_spark":{"secondary":{"usedPercent":15,"windowDurationMins":10080}}},"rate_limit_reset_credits":{"available_count":0}}"#).unwrap(),"provider_internal_api","best_effort").unwrap();
    assert_eq!(snapshot.label, "Codex Pro".into());
    assert_eq!(snapshot.windows.len(), 3);
    assert_eq!(snapshot.windows[0].used, Some(0.0));
    assert_eq!(snapshot.windows[1].label, "Spark weekly".into());
    assert_eq!(snapshot.windows[2].remaining, Some(0.0));
}

#[test]
fn codex_credits_count_unit_root_fallback_and_measured_zero_without_credits() {
    let root = normalize_codex(provider::Id("openai".into()),"Codex",100,&parse_json(r#"{"rate_limit":{"primary_window":{"used_percent":1,"limit_window_seconds":18000}},"credits":{"has_credits":true,"unlimited":false,"balance":"9370.4"}}"#).unwrap(),"provider_internal_api","best_effort").unwrap();
    let credits = root
        .windows
        .iter()
        .find(|window| window.id == "codex-credits".into())
        .unwrap();
    assert_eq!(credits.label, "Credits".into());
    assert_eq!(credits.unit, "count".into());
    assert_eq!(credits.remaining, Some(9370.4));
    assert_eq!(credits.unlimited, None);
    let zero = normalize_codex(provider::Id("openai".into()),"Codex",100,&parse_json(r#"{"rate_limit":{"primary_window":{"used_percent":1,"limit_window_seconds":18000}},"credits":{"has_credits":false,"unlimited":false,"balance":null}}"#).unwrap(),"provider_internal_api","best_effort").unwrap();
    let credits = zero
        .windows
        .iter()
        .find(|window| window.id == "codex-credits".into())
        .unwrap();
    assert_eq!(credits.unit, "count".into());
    assert_eq!(credits.remaining, Some(0.0));
    let unlimited = normalize_codex(provider::Id("openai".into()),"Codex",100,&parse_json(r#"{"rate_limit":{"primary_window":{"used_percent":1,"limit_window_seconds":18000}},"credits":{"has_credits":true,"unlimited":true,"balance":null}}"#).unwrap(),"provider_internal_api","best_effort").unwrap();
    let credits = unlimited
        .windows
        .iter()
        .find(|window| window.id == "codex-credits".into())
        .unwrap();
    assert_eq!(credits.unit, "count".into());
    assert_eq!(credits.unlimited, Some(true));
    assert_eq!(credits.remaining, None);
}

#[test]
fn organization_openai_empty_bucket_is_zero() {
    let openai = normalize_organization(
        provider::Id("openai".into()),
        "Openai",
        100,
        (0.0, 0.0),
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(openai.windows[0].used, Some(0.0));
    assert_eq!(openai.windows.len(), 6);
}

#[test]
fn organization_nonempty_buckets_filter_periods_and_sum_tokens() {
    let usage = [parse_json(r#"{"start_time":1790553600,"end_time":1790640000,"results":[{"num_model_requests":2,"input_tokens":10,"output_tokens":5},{"num_model_requests":0,"input_tokens":0,"output_tokens":0}]}"#).unwrap()];
    let costs = [parse_json(r#"{"start_time":1790553600,"end_time":1790640000,"results":[{"amount":{"currency":"usd","value":1.5}},{"amount":{"currency":"usd","value":0.5}}]}"#).unwrap()];
    let result = normalize_organization(
        provider::Id("openai".into()),
        "Openai",
        100,
        (1790640000.0, 1788220800.0),
        &usage,
        &costs,
    )
    .unwrap();
    assert_eq!(
        result.windows.iter().map(|w| w.used).collect::<Vec<_>>(),
        vec![
            Some(0.0),
            Some(2.0),
            Some(0.0),
            Some(2.0),
            Some(0.0),
            Some(15.0)
        ]
    );
    let aliased_usage = [parse_json(r#"{"start_time":1790553600,"end_time":1790640000,"results":[{"num_requests":1,"prompt_tokens":12,"completion_tokens":3},{}]}"#).unwrap()];
    assert!(
        normalize_organization(
            provider::Id("openai".into()),
            "Openai",
            100,
            (0.0, 0.0),
            &aliased_usage,
            &costs,
        )
        .is_err()
    );
    assert!(normalize_organization(provider::Id("openai".into()),"Openai",100,(0.0,0.0),&usage,&[parse_json(r#"{"start_time":0,"end_time":1,"results":[{"amount":{"currency":"eur","value":1}}]}"#).unwrap()]).is_err());
}

#[test]
fn codex_credit_additional_monthly_and_status_branches_preserve_labels_and_absence() {
    let response = parse_json(r#"{"result":{"rateLimits":{"credits":{"hasCredits":true,"balance":"18.50"},"individualLimit":{"limit":"10","spent":"3.123"},"rateLimitReachedType":" weekly ","spendControlReached":true},"additionalRateLimits":[null,{"limitId":"unknown_feature","rateLimit":{"primary":{"usedPercent":"8","windowDurationMins":60},"credits":{"unlimited":true}}},{"primary":{"usedPercent":0}}],"rateLimitsByLimitId":{"other":{"credits":{"hasCredits":false,"balance":100}}}}}"#).unwrap();
    let result = normalize_codex(
        provider::Id("openai".into()),
        "Codex",
        100,
        &response,
        "local_client_rpc",
        "client_contract",
    )
    .unwrap();
    assert_eq!(result.windows.len(), 6);
    assert_eq!(result.windows[0].remaining, Some(18.5));
    assert_eq!(result.windows[0].unit, "count".into());
    assert_eq!(result.windows[1].remaining, Some(6.88));
    assert_eq!(result.windows[2].id, "other-credits".into());
    assert_eq!(result.windows[2].unit, "count".into());
    assert_eq!(result.windows[2].remaining, Some(100.0));
    assert_eq!(result.windows[3].label, "Unknown Feature primary".into());
    assert_eq!(result.windows[4].unlimited, Some(true));
    assert!(result.windows[4].remaining.is_none());
    assert_eq!(result.windows[5].id, "additional-3-primary".into());
    assert_eq!(
        result.message,
        Some("Reached: weekly · Spend control reached".into())
    );
    assert!(
        normalize_codex(
            provider::Id("openai".into()),
            "Codex",
            100,
            &parse_json(r#"{"primary":{"usedPercent":101}}"#).unwrap(),
            "provider_internal_api",
            "best_effort"
        )
        .is_err()
    );
}

#[test]
fn claude_all_model_buckets_deduplicate_scoped_lanes_and_validate_numeric_inputs() {
    let response = parse_json(r#"{"five_hour":null,"seven_day":{"utilization":"12.345"},"seven_day_sonnet":{"utilization":20},"extra_usage":{"is_enabled":true,"used_credits":1200,"monthly_limit":1000},"limits":[{"kind":"weekly_scoped","scope":{"model":{"display_name":"Sonnet"}},"percent":99},{"kind":"other"},{"kind":"weekly_scoped","scope":{"model":{"display_name":" "}},"percent":10}]}"#).unwrap();
    let result =
        normalize_claude(provider::Id("anthropic".into()), "Claude", 100, &response).unwrap();
    assert_eq!(result.windows.len(), 3);
    assert_eq!(result.windows[0].label, "All models".into());
    assert_eq!(result.windows[0].used, Some(12.35));
    assert_eq!(result.windows[1].label, "Sonnet weekly".into());
    assert_eq!(result.windows[2].used, Some(12.0));
    assert_eq!(result.windows[2].remaining, Some(0.0));
    assert_eq!(result.windows[0].period_seconds.unwrap().get(), 604_800);
    assert_eq!(result.windows[1].period_seconds.unwrap().get(), 604_800);
    assert_eq!(result.windows[2].period_seconds, None);
    for response in [
        r#"{"seven_day":{"utilization":101}}"#,
        r#"{"extra_usage":{"is_enabled":true,"monthly_limit":"unknown"}}"#,
    ] {
        assert!(
            normalize_claude(
                provider::Id("anthropic".into()),
                "Claude",
                100,
                &parse_json(response).unwrap()
            )
            .is_err()
        );
    }
    let empty = normalize_claude(
        provider::Id("anthropic".into()),
        "Claude",
        100,
        &parse_json(
            r#"{"extra_usage":{"is_enabled":false},"unknown":{"utilization":10},"seven_day":{}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    assert!(empty.windows.is_empty());
}

#[test]
fn provider_percentage_rounding_and_unrounded_fields_follow_each_adapter_contract() {
    for (input, expected) in [
        (0.005_f64.next_down(), 0.0_f64),
        (0.005, 0.01),
        (0.005_f64.next_up(), 0.01),
        (1.005, 1.0),
        (1.125, 1.13),
        (-0.0, -0.0),
    ] {
        let response =
            parse_json(&format!(r#"{{"five_hour":{{"utilization":{input}}}}}"#)).unwrap();
        let snapshot =
            normalize_claude(provider::Id("anthropic".into()), "Claude", 100, &response).unwrap();
        assert_eq!(
            snapshot.windows[0].used.unwrap().to_bits(),
            expected.to_bits(),
            "{input:?}"
        );
    }
    let codex = normalize_codex(
        provider::Id("openai".into()),
        "Codex",
        100,
        &parse_json(r#"{"rate_limits":{"primary_window":{"used_percent":1.125}}}"#).unwrap(),
        "provider_internal_api",
        "best_effort",
    )
    .unwrap();
    assert_eq!(codex.windows[0].used, Some(1.125));
}

#[test]
fn codex_rounded_money_rejects_scaling_overflow_and_preserves_finite_bounds() {
    for (input, expected) in [
        (0.005_f64, 0.01_f64),
        (1.125, 1.13),
        (f64::MAX / 100.0, f64::MAX / 100.0),
    ] {
        let response = parse_json(&format!(r#"{{"credits":{{"balance":{input}}}}}"#)).unwrap();
        let snapshot = normalize_codex(
            provider::Id("openai".into()),
            "Codex",
            100,
            &response,
            "provider_internal_api",
            "best_effort",
        )
        .unwrap();
        assert_eq!(snapshot.windows[0].remaining, Some(expected));
    }
    for input in [f64::MAX / 100.0, f64::MAX] {
        let input = input.next_up();
        let response = parse_json(&format!(r#"{{"credits":{{"balance":"{input}"}}}}"#)).unwrap();
        assert!(
            normalize_codex(
                provider::Id("openai".into()),
                "Codex",
                100,
                &response,
                "provider_internal_api",
                "best_effort"
            )
            .is_err(),
            "{input:?}"
        );
    }
    for input in ["-0.005", "NaN", "Infinity"] {
        let response = parse_json(&format!(r#"{{"credits":{{"balance":"{input}"}}}}"#)).unwrap();
        assert!(
            normalize_codex(
                provider::Id("openai".into()),
                "Codex",
                100,
                &response,
                "provider_internal_api",
                "best_effort"
            )
            .is_err(),
            "{input}"
        );
    }
}

#[test]
fn antigravity_cli_groups_preserve_reported_quota_and_resets() {
    use ycoding_core::resources::model::quota::normalize_antigravity;
    let response = parse_json(r#"{"status":"success","command":{"data":{"description":"Quota","groups":[{"name":"Models","description":"Limits","buckets":[{"id":"model-week","name":"Model","window":"weekly","remaining_fraction":0.25,"reset_time":"2026-01-01T00:00:00Z"},{"id":"model-short","name":"Model","window":"5h","remaining_fraction":0.8},{"id":"other","name":"person@example.test","window":"monthly"},{"id":"model-week","window":"7d","remaining_fraction":"0"}]}]}}}"#).unwrap();
    let snapshot = normalize_antigravity(100, &response).unwrap();
    assert_eq!(snapshot.provider_id, provider::Id("antigravity".into()));
    assert_eq!(snapshot.source, "local_client_rpc".into());
    assert_eq!(snapshot.stability, "client_contract".into());
    assert_eq!(snapshot.status, "available".into());
    assert_eq!(snapshot.profile, None);
    let windows = &snapshot.windows;
    assert_eq!(windows.len(), 4);
    assert_eq!(
        windows.iter().map(|w| w.id.clone()).collect::<Vec<_>>(),
        [
            "antigravity-model-week".into(),
            "antigravity-model-short".into(),
            "antigravity-other".into(),
            "antigravity-model-week-0-3".into(),
        ]
    );
    assert_eq!(windows[0].group, Some("Models".into()));
    assert_eq!(windows[0].label, "Model · weekly".into());
    assert_eq!(windows[0].unit, "percent".into());
    assert_eq!(windows[0].limit, Some(100.0));
    assert_eq!(windows[0].remaining, Some(25.0));
    assert_eq!(windows[0].used, Some(75.0));
    assert_eq!(windows[0].reset_at.unwrap().get(), 1767225600000);
    assert_eq!(windows[0].period_seconds.unwrap().get(), 604_800);
    assert_eq!(windows[1].period_seconds.unwrap().get(), 18_000);
    assert_eq!(windows[1].reset_at, None);
    assert_eq!(windows[2].label, "Quota · monthly".into());
    assert_eq!(windows[2].period_seconds, None);
    assert_eq!(
        (windows[2].used, windows[2].remaining, windows[2].limit),
        (None, None, None)
    );
    assert_eq!(windows[3].period_seconds.unwrap().get(), 604_800);
    assert_eq!(windows[3].remaining, Some(0.0));
    assert_eq!(windows[3].used, Some(100.0));

    let empty = parse_json(r#"{"status":"success","command":{"data":{"groups":[]}}}"#).unwrap();
    assert!(
        normalize_antigravity(100, &empty)
            .unwrap()
            .windows
            .is_empty()
    );
    for invalid in [
        r#"{"status":"error","command":{"data":{"groups":[]}}}"#,
        r#"{"command":{"data":{"groups":[]}}}"#,
        r#"{"status":"success","command":{"data":{}}}"#,
        r#"{"status":"success","command":{"data":{"groups":[{"name":"Models"}]}}}"#,
        r#"{"status":"success","command":{"data":{"groups":[{"buckets":[{"remaining_fraction":1.5}]}]}}}"#,
        r#"{"status":"success","command":{"data":{"groups":[{"buckets":[{"remaining_fraction":-0.1}]}]}}}"#,
        r#"{"status":"success","command":{"data":{"groups":[{"buckets":[{"reset_time":"not a time"}]}]}}}"#,
    ] {
        assert!(
            normalize_antigravity(100, &parse_json(invalid).unwrap()).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn claude_promotional_and_currency_plus_codex_reset_after_seconds_normalize() {
    let claude = normalize_claude(
        provider::Id("anthropic".into()),
        "Claude",
        10_000,
        &parse_json(
            r#"{"omelette_promotional":{"utilization":35,"resets_at":1767225600},"extra_usage":{"is_enabled":true,"used_credits":250,"monthly_limit":1000,"currency":"EUR"}}"#,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(claude.windows.len(), 2);
    let promo = claude
        .windows
        .iter()
        .find(|w| w.id == "omelette-promotional".into())
        .unwrap();
    assert_eq!(promo.label, "Promotional".into());
    assert_eq!(promo.used, Some(35.0));
    assert_eq!(promo.period_seconds, None);
    let extra = claude
        .windows
        .iter()
        .find(|w| w.id == "extra-usage".into())
        .unwrap();
    assert_eq!(extra.unit, "eur".into());

    let codex = normalize_codex(
        provider::Id("openai".into()),
        "Codex",
        10_000,
        &parse_json(
            r#"{"rate_limits":{"primary_window":{"used_percent":12,"limit_window_seconds":18000,"reset_after_seconds":120}}}"#,
        )
        .unwrap(),
        "provider_internal_api",
        "best_effort",
    )
    .unwrap();
    assert_eq!(codex.windows[0].reset_at.unwrap().get(), 130_000);
}

#[test]
fn codex_dual_view_merges_one_bucket_and_preserves_reported_durations() {
    let response = parse_json(r#"{
        "rateLimits":{"limitId":"codex","primary":{"usedPercent":25,"windowDurationMins":15,"resetsAt":1730947200},"credits":{"balance":3}},
        "rateLimitsByLimitId":{
            "codex":{"primary":{"usedPercent":25,"windowDurationMins":15},"secondary":{"usedPercent":5},"credits":{"balance":3}},
            "codex_spark":{"primary":{"usedPercent":4,"windowDurationMins":10080}}
        },
        "additionalRateLimits":[{"limitId":"codex_spark","rateLimit":{"primary":{"usedPercent":4,"windowDurationMins":10080}}}]
    }"#).unwrap();
    let result = normalize_codex(
        provider::Id("openai".into()),
        "Codex",
        100,
        &response,
        "local_client_rpc",
        "client_contract",
    )
    .unwrap();
    assert_eq!(result.windows.len(), 4);
    let find = |id: &str| {
        result
            .windows
            .iter()
            .find(|w| w.id.as_str() == Some(id))
            .unwrap()
    };
    let primary = find("codex-primary");
    assert_eq!(primary.used, Some(25.0));
    assert_eq!(primary.period_seconds.unwrap().get(), 900);
    assert_eq!(primary.reset_at.unwrap().get(), 1730947200000);
    assert_eq!(primary.label.as_str(), Some("15-minute"));
    assert_eq!(find("codex-secondary").label.as_str(), Some("Secondary"));
    assert_eq!(find("codex-credits").remaining, Some(3.0));
    assert_eq!(
        find("codex_spark-primary").label.as_str(),
        Some("Spark weekly")
    );
}
