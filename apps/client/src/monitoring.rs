use serde_json::Value;

pub fn lines(value: &Value) -> Vec<String> {
    fn fields(value: &Value, keys: &[(&str, &str)]) -> String {
        keys.iter()
            .filter_map(|(key, label)| {
                let value = &value[*key];
                let text = match value {
                    Value::String(text) => text.chars().take(256).collect(),
                    Value::Number(number) => number.to_string(),
                    _ => return None,
                };
                Some(format!("{label}: {text}"))
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }
    let live = &value["live"];
    let history = &value["historical"];
    let mut lines = vec![
        format!("Scope: {}", value["scope"].as_str().unwrap_or("unknown")),
        format!(
            "Live: {}",
            fields(
                live,
                &[
                    ("state", "state"),
                    ("observedAtMs", "observed at (Unix ms)")
                ]
            )
        ),
        format!(
            "History: {}",
            fields(
                history,
                &[
                    ("availability", "availability"),
                    ("generatedAtMs", "published at (Unix ms)"),
                    ("windowStartMs", "window start (Unix ms)"),
                    ("runtimeGeneration", "runtime generation"),
                    ("version", "version"),
                    ("build", "build"),
                    ("droppedSamples", "generation-wide dropped samples")
                ]
            )
        ),
    ];
    if history["droppedSamples"]
        .as_u64()
        .is_some_and(|count| count > 0)
    {
        lines.push("Coverage: Partial generation capture; window loss unknown".into());
    }
    let provider = &value["provider"];
    if provider.is_object() {
        lines.push(format!(
            "Provider: {}",
            fields(
                provider,
                &[
                    ("availability", "availability"),
                    ("generatedAtMs", "published at (Unix ms)"),
                    ("windowStartMs", "window start (Unix ms)"),
                    ("samples", "request samples"),
                    ("completed", "reported completed"),
                    ("failed", "reported failed"),
                    ("cancelled", "reported cancelled"),
                    ("firstTokenSamples", "first-token samples"),
                    ("firstTokenP95Ms", "first-token p95 (ms)"),
                    ("totalSamples", "total-duration samples"),
                    ("totalP95Ms", "total-duration p95 (ms)"),
                    ("generationSamples", "generation samples"),
                    ("generationTokensPerSecond", "generation (tokens/s)"),
                ]
            )
        ));
    }
    let tasks = &value["tasks"];
    if tasks.is_object() {
        lines.push(format!(
            "Managed tasks: {}",
            fields(
                tasks,
                &[
                    ("availability", "availability"),
                    ("generatedAtMs", "published at (Unix ms)"),
                    ("windowStartMs", "creation window start (Unix ms)"),
                    ("samples", "retained tasks created in window"),
                    ("nonterminal", "nonterminal"),
                    ("completed", "recorded completed"),
                    ("failed", "recorded failed"),
                    ("cancelled", "recorded cancelled"),
                    ("lost", "recorded lost"),
                    ("unknown", "unknown state"),
                ]
            )
        ));
    }
    for (key, label, keys) in [
        (
            "rows",
            "Metric",
            &[
                ("metric", "metric"),
                ("unit", "unit"),
                ("generatedAtMs", "published at (Unix ms)"),
                ("windowStartMs", "window start (Unix ms)"),
                ("cohort", "cohort"),
                ("lastObservedAtMs", "last observed (Unix ms)"),
                ("samples", "retained samples"),
                ("failures", "non-OK samples"),
                ("mean", "mean"),
                ("p50", "p50"),
                ("p95", "p95"),
            ][..],
        ),
        (
            "incidents",
            "Incident",
            &[
                ("metric", "metric"),
                ("outcome", "outcome"),
                ("atMs", "observed at (Unix ms)"),
                ("precedingSamples", "preceding samples"),
                ("class", "class"),
                ("keyMatches", "correlated key matches"),
                ("occurrences", "occurrences"),
            ][..],
        ),
        (
            "regressions",
            "Regression hypothesis",
            &[
                ("metric", "metric"),
                ("workload", "workload"),
                ("matchedHours", "matched hours"),
                ("baselineVersion", "baseline version"),
                ("baselineBuild", "baseline build"),
                ("baselineSamples", "baseline samples"),
                ("currentSamples", "current samples"),
            ][..],
        ),
    ] {
        let rows = history[key].as_array();
        if matches!(history["availability"].as_str(), Some("fresh" | "stale")) {
            lines.push(format!("{label} count: {}", rows.map_or(0, Vec::len)));
            if let Some(rows) = rows {
                lines.extend(rows.iter().map(|row| {
                    let detail = fields(row, keys);
                    match key {
                        "rows" => format!("{label}: {detail}"),
                        "incidents" => {
                            format!("{label}: {detail} · Nearby observations, not a cause")
                        }
                        _ => match row["changeFraction"].as_f64() {
                            Some(fraction) => format!(
                                "{label}: {detail} · Change: {:.1}% · Not a causal finding",
                                fraction * 100.0
                            ),
                            None => format!("{label}: {detail} · Not a causal finding"),
                        },
                    }
                }));
            }
        }
    }
    lines
}
