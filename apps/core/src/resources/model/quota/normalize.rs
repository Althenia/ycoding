use super::{Error, amount, empty, window};
use crate::resources::catalog::{
    field,
    models_dev::{date_millis, text},
};
use ycoding_schema::{
    JsonValue, provider,
    provider_usage::{Snapshot, Window},
    schema::NonNegativeInt,
};

pub fn normalize_antigravity(now: i64, response: &JsonValue) -> Result<Snapshot, Error> {
    if field(response, "status").and_then(text) != Some("success") {
        return Err(Error::InvalidResponse);
    }
    let data = field(response, "command")
        .and_then(|value| field(value, "data"))
        .ok_or(Error::InvalidResponse)?;
    let Some(JsonValue::Array(groups)) = field(data, "groups") else {
        return Err(Error::InvalidResponse);
    };
    let mut snapshot = empty(
        provider::Id("antigravity".into()),
        "Antigravity",
        now,
        "local_client_rpc",
        "client_contract",
    );
    let mut ids = std::collections::BTreeSet::new();
    for (group_index, group) in groups.iter().enumerate() {
        let Some(JsonValue::Array(buckets)) = field(group, "buckets") else {
            return Err(Error::InvalidResponse);
        };
        let group_name = display_text(field(group, "name"));
        for (index, bucket) in buckets.iter().enumerate() {
            let period = display_text(field(bucket, "window"));
            let name = display_text(field(bucket, "name")).unwrap_or("Quota");
            let label = match period {
                Some(period) => format!("{name} · {period}"),
                None => name.to_owned(),
            };
            let reported = field(bucket, "id")
                .and_then(text)
                .map(safe_id)
                .filter(|id| !id.is_empty() && id.len() <= 64);
            let mut id = format!(
                "antigravity-{}",
                reported.unwrap_or_else(|| format!("{group_index}-{index}"))
            );
            if !ids.insert(id.clone()) {
                id = format!("{id}-{group_index}-{index}");
                if !ids.insert(id.clone()) {
                    return Err(Error::InvalidResponse);
                }
            }
            let mut w = window(&id, &label, "percent");
            w.group = group_name.map(Into::into);
            if let Some(remaining) = numeric(field(bucket, "remaining_fraction"), 1.0)? {
                w.limit = Some(100.0);
                w.remaining = Some(round(remaining * 100.0));
                w.used = Some(round((1.0 - remaining) * 100.0));
            }
            w.reset_at = reset(field(bucket, "reset_time"))?;
            w.period_seconds = period.and_then(period_seconds);
            snapshot.windows.push(w);
        }
    }
    Ok(snapshot)
}

fn display_text(value: Option<&JsonValue>) -> Option<&str> {
    value.and_then(text).map(str::trim).filter(|value| {
        !value.is_empty()
            && value.chars().count() <= 80
            && !value.contains('@')
            && !value.chars().any(char::is_control)
    })
}

fn period_seconds(value: &str) -> Option<NonNegativeInt> {
    let value = value.to_ascii_lowercase();
    let seconds = match value.as_str() {
        "daily" => 86_400,
        "weekly" => 604_800,
        _ => {
            let unit = match value.chars().last()? {
                'm' => 60,
                'h' => 3_600,
                'd' => 86_400,
                'w' => 604_800,
                _ => return None,
            };
            let count = value[..value.len() - 1].parse::<i64>().ok()?;
            count.checked_mul(unit).filter(|seconds| *seconds > 0)?
        }
    };
    NonNegativeInt::new(seconds).ok()
}

pub fn normalize_claude(
    provider: provider::Id,
    label: &str,
    now: i64,
    response: &JsonValue,
) -> Result<Snapshot, Error> {
    let JsonValue::Object(root) = response else {
        return Err(Error::InvalidResponse);
    };
    let mut snapshot = empty(provider, label, now, "provider_internal_api", "best_effort");
    for (key, value) in root.iter() {
        let Some(key) = key.as_str() else {
            continue;
        };
        if key == "extra_usage" {
            if field(value, "is_enabled") != Some(&JsonValue::Bool(true)) {
                continue;
            }
            let used = amount(field(value, "used_credits"))?.map(|n| round(n / 100.0));
            let limit = amount(field(value, "monthly_limit"))?.map(|n| round(n / 100.0));
            if used.is_none() && limit.is_none() {
                continue;
            }
            let unit = field(value, "currency")
                .and_then(text)
                .map(str::trim)
                .filter(|currency| !currency.is_empty() && currency.is_ascii())
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| "usd".into());
            let mut w = window("extra-usage", "Extra usage", &unit);
            w.used = used;
            w.limit = limit;
            w.remaining = used
                .zip(limit)
                .map(|(used, limit)| round((limit - used).max(0.0)));
            snapshot.windows.push(w);
            continue;
        }
        if key != "five_hour"
            && key != "seven_day"
            && !key.starts_with("seven_day_")
            && key != "omelette_promotional"
        {
            continue;
        }
        if *value == JsonValue::Null {
            continue;
        }
        if !matches!(value, JsonValue::Object(_)) {
            return Err(Error::InvalidResponse);
        }
        let Some(used) = numeric(field(value, "utilization"), 100.0)? else {
            continue;
        };
        let label = if key == "five_hour" {
            "Session".into()
        } else if key == "seven_day" {
            "All models".into()
        } else if key == "omelette_promotional" {
            "Promotional".into()
        } else {
            format!("{} weekly", capitalize(&key[10..].replace('_', " ")))
        };
        let mut w = window(&key.replace('_', "-"), &label, "percent");
        w.used = Some(round(used));
        w.reset_at = reset(field(value, "resets_at"))?;
        w.period_seconds = match key {
            "five_hour" => NonNegativeInt::new(18_000).ok(),
            "omelette_promotional" => None,
            _ => NonNegativeInt::new(604_800).ok(),
        };
        snapshot.windows.push(w);
    }
    if let Some(JsonValue::Array(limits)) = field(response, "limits") {
        for entry in limits {
            if field(entry, "kind").and_then(text) != Some("weekly_scoped") {
                continue;
            }
            let Some(model) = field(entry, "scope")
                .and_then(|v| field(v, "model"))
                .and_then(|v| field(v, "display_name"))
                .and_then(text)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(used) = numeric(field(entry, "percent"), 100.0)? else {
                continue;
            };
            let id = format!("seven-day-{}", model.to_lowercase().replace(' ', "-"));
            if snapshot.windows.iter().any(|w| w.id == id.as_str().into()) {
                continue;
            }
            let mut w = window(&id, &format!("{model} weekly"), "percent");
            w.used = Some(round(used));
            w.reset_at = reset(field(entry, "resets_at"))?;
            w.period_seconds = NonNegativeInt::new(604_800).ok();
            snapshot.windows.push(w);
        }
    }
    Ok(snapshot)
}

pub fn normalize_organization(
    provider: provider::Id,
    label: &str,
    now: i64,
    starts: (f64, f64),
    usage: &[JsonValue],
    costs: &[JsonValue],
) -> Result<Snapshot, Error> {
    let (week, month) = starts;
    let mut snapshot = empty(provider, label, now, "provider_api", "stable");
    let usage = usage
        .iter()
        .map(|value| {
            let start = required(value, "start_time")?.trunc();
            required(value, "end_time")?;
            let Some(JsonValue::Array(results)) = field(value, "results") else {
                return Err(Error::InvalidResponse);
            };
            let mut requests = 0.0;
            let mut tokens = 0.0;
            for result in results {
                if !matches!(result, JsonValue::Object(_)) {
                    return Err(Error::InvalidResponse);
                }
                for key in ["num_model_requests", "input_tokens", "output_tokens"] {
                    let value = required(result, key)?;
                    if key == "num_model_requests" {
                        requests += value;
                    } else {
                        tokens += value;
                    }
                }
            }
            Ok((start, requests, tokens))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let costs = costs
        .iter()
        .map(|value| {
            let start = required(value, "start_time")?.trunc();
            required(value, "end_time")?;
            let Some(JsonValue::Array(results)) = field(value, "results") else {
                return Err(Error::InvalidResponse);
            };
            let mut total = 0.0;
            for result in results {
                let amount = field(result, "amount").ok_or(Error::InvalidResponse)?;
                if field(amount, "currency").and_then(text) != Some("usd") {
                    return Err(Error::InvalidResponse);
                }
                total += required(amount, "value")?;
            }
            Ok((start, total))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    for (id, label, start) in [
        ("week-cost", "This week", week),
        ("month-cost", "This month", month),
    ] {
        let mut w = window(id, label, "usd");
        w.used = Some(
            costs
                .iter()
                .filter(|(s, _)| *s >= start)
                .map(|(_, v)| *v)
                .sum(),
        );
        snapshot.windows.push(w);
    }
    for (id, label, unit, start, tokens) in [
        ("week-requests", "Weekly requests", "requests", week, false),
        (
            "month-requests",
            "Monthly requests",
            "requests",
            month,
            false,
        ),
        ("week-tokens", "Weekly tokens", "tokens", week, true),
        ("month-tokens", "Monthly tokens", "tokens", month, true),
    ] {
        let mut w = window(id, label, unit);
        w.used = Some(
            usage
                .iter()
                .filter(|(s, _, _)| *s >= start)
                .map(|(_, r, t)| if tokens { *t } else { *r })
                .sum(),
        );
        snapshot.windows.push(w);
    }
    Ok(snapshot)
}
pub fn normalize_codex(
    provider: provider::Id,
    label: &str,
    now: i64,
    response: &JsonValue,
    source: &str,
    stability: &str,
) -> Result<Snapshot, Error> {
    if !matches!(response, JsonValue::Object(_)) {
        return Err(Error::InvalidResponse);
    }
    let root = field(response, "result")
        .filter(|v| matches!(v, JsonValue::Object(_)))
        .unwrap_or(response);
    let global = first(
        root,
        &["rateLimits", "rate_limits", "rateLimit", "rate_limit"],
    )
    .unwrap_or(root);
    if !matches!(global, JsonValue::Object(_)) {
        return Err(Error::InvalidResponse);
    }
    let mut snapshot = empty(provider, label, now, source, stability);
    let plan = first(global, &["planType", "plan_type"])
        .or_else(|| first(root, &["planType", "plan_type"]))
        .and_then(text)
        .map(str::to_lowercase);
    if let Some(plan @ ("pro" | "plus")) = plan.as_deref()
        && !label.to_lowercase().contains(plan)
    {
        snapshot.label = format!("{label} {}", capitalize(plan)).into();
    }
    let primary_id = first(global, &["limitId", "limit_id"])
        .and_then(text)
        .unwrap_or("codex");
    let mut buckets = vec![(primary_id.to_owned(), global.clone())];
    let mut merge = |id: &str, limits: &JsonValue| {
        if let Some((_, previous)) = buckets.iter_mut().find(|(key, _)| key == id) {
            *previous = crate::resources::catalog::merge_json(previous, limits);
        } else {
            buckets.push((id.to_owned(), limits.clone()));
        }
    };
    if let Some(JsonValue::Object(by_id)) =
        first(root, &["rateLimitsByLimitId", "rate_limits_by_limit_id"])
    {
        for (id, value) in by_id.iter() {
            merge(id.as_str().ok_or(Error::InvalidResponse)?, value);
        }
    }
    if let Some(JsonValue::Array(additional)) =
        first(root, &["additionalRateLimits", "additional_rate_limits"])
    {
        for (index, value) in additional.iter().enumerate() {
            if !matches!(value, JsonValue::Object(_)) {
                continue;
            }
            let limits = first(value, &["rateLimit", "rate_limit"]).unwrap_or(value);
            let id = first(
                value,
                &[
                    "limitId",
                    "limit_id",
                    "limitName",
                    "limit_name",
                    "meteredFeature",
                    "metered_feature",
                ],
            )
            .and_then(text)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("additional-{}", index + 1));
            merge(&id, limits);
        }
    }
    for (id, limits) in buckets {
        let named = id != primary_id;
        let credits = field(&limits, "credits")
            .filter(|value| **value != JsonValue::Null)
            .or_else(|| if named { None } else { field(root, "credits") });
        codex_windows(&mut snapshot.windows, &limits, &id, named, now, credits)?;
    }
    if let Some(credits) = first(root, &["rateLimitResetCredits", "rate_limit_reset_credits"])
        && let Some(available) = numeric(
            first(credits, &["availableCount", "available_count"]),
            9007199254740991.0,
        )?
    {
        let mut w = window("reset-credits", "Reset credits", "count");
        w.remaining = Some(available);
        snapshot.windows.push(w);
    }
    let reached = first(global, &["rateLimitReachedType", "rate_limit_reached_type"])
        .or_else(|| first(root, &["rateLimitReachedType", "rate_limit_reached_type"]))
        .and_then(text)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let spend = first(global, &["spendControlReached", "spend_control_reached"])
        .or_else(|| first(root, &["spendControlReached", "spend_control_reached"]))
        == Some(&JsonValue::Bool(true));
    let messages = [
        reached.map(|s| format!("Reached: {s}")),
        spend.then(|| "Spend control reached".into()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    if !messages.is_empty() {
        snapshot.message = Some(messages.join(" · ").into());
    }
    Ok(snapshot)
}
fn codex_windows(
    windows: &mut Vec<Window>,
    value: &JsonValue,
    id: &str,
    named: bool,
    now: i64,
    credits: Option<&JsonValue>,
) -> Result<(), Error> {
    if !matches!(value, JsonValue::Object(_)) {
        return Err(Error::InvalidResponse);
    }
    let label = limit_label(id);
    for (keys, kind, fallback) in [
        (
            ["primary", "primaryWindow", "primary_window"],
            "primary",
            "Primary",
        ),
        (
            ["secondary", "secondaryWindow", "secondary_window"],
            "secondary",
            "Secondary",
        ),
    ] {
        let Some(value) = first(value, &keys).filter(|v| **v != JsonValue::Null) else {
            continue;
        };
        if !matches!(value, JsonValue::Object(_)) {
            return Err(Error::InvalidResponse);
        }
        let Some(used) = numeric(first(value, &["usedPercent", "used_percent"]), 100.0)? else {
            continue;
        };
        let minutes = numeric(
            first(value, &["windowDurationMins", "window_duration_mins"]),
            9007199254740991.0,
        )?
        .or(numeric(
            first(value, &["limitWindowSeconds", "limit_window_seconds"]),
            9007199254740991.0,
        )?
        .map(|s| s / 60.0));
        let label = if minutes == Some(300.0) {
            if named {
                format!("{label} 5-hour")
            } else {
                "5-hour".into()
            }
        } else if minutes == Some(10080.0) {
            if named {
                format!("{label} weekly")
            } else {
                "Weekly".into()
            }
        } else if named {
            format!("{label} {kind}")
        } else if let Some(minutes) = minutes.filter(|n| *n > 0.0) {
            format!("{minutes}-minute")
        } else {
            fallback.into()
        };
        let mut w = window(&safe_id(&format!("{id}-{kind}")), &label, "percent");
        w.used = Some(used);
        w.reset_at = reset(first(
            value,
            &["resetsAt", "resets_at", "resetAt", "reset_at"],
        ))?
        .or_else(|| {
            numeric(
                first(value, &["resetAfterSeconds", "reset_after_seconds"]),
                9007199254740991.0,
            )
            .ok()
            .flatten()
            .and_then(|seconds| {
                let target = (now as f64 + seconds * 1000.0).trunc();
                integer(target).ok()
            })
        });
        w.period_seconds = minutes.map(|n| integer((n * 60.0).trunc())).transpose()?;
        windows.push(w);
    }
    if let Some(credits @ JsonValue::Object(_)) = credits {
        let unlimited = field(credits, "unlimited") == Some(&JsonValue::Bool(true));
        let balance = money(field(credits, "balance"))?.or_else(|| {
            (first(credits, &["hasCredits", "has_credits"]) == Some(&JsonValue::Bool(false)))
                .then_some(0.0)
        });
        if unlimited || balance.is_some() {
            let mut w = window(
                &safe_id(&format!("{id}-credits")),
                &if named {
                    format!("{label} credits")
                } else {
                    "Credits".into()
                },
                "count",
            );
            w.unlimited = unlimited.then_some(true);
            w.remaining = balance;
            windows.push(w);
        }
    }
    if let Some(value @ JsonValue::Object(_)) =
        first(value, &["individualLimit", "individual_limit"])
    {
        let limit = money(first(
            value,
            &["limit", "total", "monthlyLimit", "monthly_limit"],
        ))?;
        let used = money(first(value, &["used", "spent", "current"]))?;
        if limit.is_some() || used.is_some() {
            let mut w = window(
                &safe_id(&format!("{id}-monthly-credits")),
                &if named {
                    format!("{label} monthly credits")
                } else {
                    "Monthly credits".into()
                },
                "usd",
            );
            w.limit = limit;
            w.used = used;
            w.remaining = used
                .zip(limit)
                .map(|(used, limit)| round((limit - used).max(0.0)));
            windows.push(w);
        }
    }
    Ok(())
}
pub(crate) fn first<'a>(value: &'a JsonValue, keys: &[&str]) -> Option<&'a JsonValue> {
    keys.iter()
        .find_map(|key| field(value, key).filter(|v| **v != JsonValue::Null))
}
fn required(value: &JsonValue, key: &str) -> Result<f64, Error> {
    amount(field(value, key))?.ok_or(Error::InvalidResponse)
}
fn numeric(value: Option<&JsonValue>, maximum: f64) -> Result<Option<f64>, Error> {
    let parsed = match value {
        Some(JsonValue::String(s)) => Some(JsonValue::Number(
            s.as_str()
                .ok_or(Error::InvalidResponse)?
                .trim()
                .parse::<f64>()
                .map_err(|_| Error::InvalidResponse)?,
        )),
        _ => None,
    };
    let number = amount(parsed.as_ref().or(value))?;
    if number.is_some_and(|n| n > maximum) {
        return Err(Error::InvalidResponse);
    }
    Ok(number)
}
fn money(value: Option<&JsonValue>) -> Result<Option<f64>, Error> {
    if value.and_then(text) == Some("") {
        return Ok(None);
    }
    let value = numeric(value, f64::MAX)?.map(round);
    if value.is_some_and(|value| !value.is_finite()) {
        return Err(Error::InvalidResponse);
    }
    Ok(value)
}
pub(crate) fn reset(value: Option<&JsonValue>) -> Result<Option<NonNegativeInt>, Error> {
    if matches!(value, None | Some(JsonValue::Null)) || value.and_then(text) == Some("") {
        return Ok(None);
    }
    if let Ok(Some(number)) = numeric(value, 9007199254740991.0) {
        return Ok(Some(integer(
            (if number < 10000000000.0 {
                number * 1000.0
            } else {
                number
            })
            .trunc(),
        )?));
    }
    Ok(Some(integer(
        value
            .and_then(text)
            .and_then(date_millis)
            .ok_or(Error::InvalidResponse)?,
    )?))
}
fn integer(number: f64) -> Result<NonNegativeInt, Error> {
    if !number.is_finite() || number < 0.0 || number.fract() != 0.0 || number > 9007199254740991.0 {
        return Err(Error::InvalidResponse);
    }
    NonNegativeInt::new(number as i64).map_err(|_| Error::InvalidResponse)
}
fn round(number: f64) -> f64 {
    let scaled = number * 100.0;
    let fraction = scaled.fract();
    let rounded = if fraction >= 0.5 {
        scaled.ceil()
    } else if fraction < -0.5 {
        scaled.floor()
    } else {
        scaled.trunc()
    };
    rounded / 100.0
}
fn capitalize(value: &str) -> String {
    let mut c = value.chars();
    c.next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default()
        + c.as_str()
}
fn limit_label(value: &str) -> String {
    if value.to_ascii_lowercase().contains("spark") {
        return "Spark".into();
    }
    let value = if value
        .get(..5)
        .is_some_and(|value| value.eq_ignore_ascii_case("codex"))
    {
        value[5..].trim_start_matches(['-', '_'])
    } else {
        value
    };
    let label = value
        .split(['-', '_'])
        .filter(|s| !s.is_empty())
        .map(capitalize)
        .collect::<Vec<_>>()
        .join(" ");
    if label.is_empty() {
        "Codex".into()
    } else {
        label
    }
}
fn safe_id(value: &str) -> String {
    let mut result = String::new();
    for c in value.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || "._-".contains(c) {
            result.push(c);
        } else if !result.ends_with('-') {
            result.push('-');
        }
    }
    result.trim_matches('-').into()
}

#[cfg(test)]
mod rounding_tests {
    use super::round;

    #[test]
    fn half_ties_round_toward_positive_infinity() {
        let cases = [
            (0.005_f64, 0.01_f64),
            (-0.005, -0.0),
            (1.125, 1.13),
            (-1.125, -1.12),
            (2.675, 2.68),
            (-2.675, -2.67),
            (1.005, 1.0),
        ];
        assert_eq!(
            cases.map(|(value, _)| round(value).to_bits()),
            cases.map(|(_, expected)| expected.to_bits())
        );
    }

    #[test]
    fn adjacent_non_ties_keep_their_side_of_the_half_boundary() {
        for (value, expected) in [
            (0.005_f64.next_down(), 0.0_f64),
            (0.005_f64.next_up(), 0.01),
            ((-0.005_f64).next_down(), -0.01),
            ((-0.005_f64).next_up(), -0.0),
            (1.125_f64.next_down(), 1.12),
            (1.125_f64.next_up(), 1.13),
            ((-1.125_f64).next_down(), -1.13),
            ((-1.125_f64).next_up(), -1.12),
        ] {
            assert_eq!(round(value).to_bits(), expected.to_bits(), "{value:?}");
        }
    }

    #[test]
    fn signed_zero_and_small_values_retain_their_zero_sign() {
        for (value, expected) in [
            (0.0_f64, 0.0_f64),
            (-0.0, -0.0),
            (0.001, 0.0),
            (-0.001, -0.0),
        ] {
            assert_eq!(round(value).to_bits(), expected.to_bits(), "{value:?}");
        }
    }

    #[test]
    fn scaling_retains_large_integral_values_and_exposes_nonfinite_results() {
        for value in [2_f64.powi(52), f64::MAX / 100.0] {
            assert_eq!(round(value), value);
        }
        assert_eq!(round(f64::MAX), f64::INFINITY);
        assert_eq!(round(-f64::MAX), f64::NEG_INFINITY);
        assert!(round(f64::NAN).is_nan());
    }
}
