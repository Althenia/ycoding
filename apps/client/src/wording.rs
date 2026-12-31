use serde_json::Value;

pub const NOT_PRICED: &str = "Not priced";
pub const NO_RECORDED_COST: &str = "No recorded cost";

pub fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
}

pub fn revert_report(undone: bool, revert: &Value) -> String {
    let verb = if undone { "undone" } else { "redone" };
    let files = revert["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| file["file"].as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let skipped = revert["skipped"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some(format!(
                "{} ({})",
                entry["file"].as_str()?,
                entry["reason"].as_str()?
            ))
        })
        .collect::<Vec<_>>()
        .join("; ");
    let missed = if skipped.is_empty() {
        String::new()
    } else {
        format!("Not restored: {skipped}.")
    };
    if !files.is_empty() {
        let head = if undone { "Undone" } else { "Redone" };
        return format!("{head}: {files}. {missed}").trim_end().to_owned();
    }
    if missed.is_empty() {
        format!("Conversation {verb}. No files changed.")
    } else {
        format!("Nothing was {verb}. {missed}")
    }
}

pub fn prompt_label(asked: Option<&str>, number: usize) -> String {
    asked
        .and_then(|text| text.lines().map(str::trim).find(|line| !line.is_empty()))
        .map_or_else(
            || format!("Prompt {number}"),
            |line| line.chars().take(60).collect(),
        )
}

pub const INTERRUPTED_VIEW: &str = "Interrupted update · the unfinished view is not shown";

pub fn undo_unavailable(reason: &str) -> String {
    format!("Undo is not available for this turn: {reason}. Nothing was changed.")
}

pub fn recorded(amount: &str) -> String {
    format!("{amount} recorded")
}

/// What a Session's own messages amount to, in the words every client uses.
pub fn original_history(original: &Value) -> Option<String> {
    let messages = original["messages"].as_u64()?;
    let tokens = original["estimatedTokens"].as_u64()?;
    let start = if original["earliestMessageID"].is_string() {
        ""
    } else {
        " No message is stored."
    };
    let gone = if original["complete"].as_bool()? {
        ""
    } else {
        " Earlier messages are no longer stored."
    };
    let noun = if messages == 1 { "message" } else { "messages" };
    Some(format!(
        "Whole history: {} {noun}, about {} tokens (estimate).{start}{gone}",
        grouped(messages),
        grouped(tokens)
    ))
}

pub fn updated(time: &str, updating: bool) -> String {
    if updating {
        format!("Updated {time} · Updating")
    } else {
        format!("Updated {time}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriceCoverage {
    pub priced: u64,
    pub total: u64,
}

impl PriceCoverage {
    pub fn read(metrics: &Value) -> Option<Self> {
        let coverage = &metrics["costCoverage"];
        let priced = coverage["pricedRequests"].as_u64()?;
        let unpriced = coverage["unpricedRequests"].as_u64()?;
        (unpriced > 0).then(|| Self {
            priced,
            total: priced.saturating_add(unpriced),
        })
    }

    pub fn label(self) -> String {
        if self.total == 1 && self.priced == 0 {
            "No price for this request.".into()
        } else if self.priced == 0 {
            format!("No prices for these {} requests.", grouped(self.total))
        } else {
            format!(
                "{} of {} requests priced",
                grouped(self.priced),
                grouped(self.total)
            )
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitStatus {
    pub message: String,
    pub sign_in: bool,
}

pub fn provider_limit_status(
    snapshot: &Value,
    now: u64,
    time: impl Fn(u64) -> String,
) -> Option<LimitStatus> {
    let text = |key: &str| snapshot[key].as_str().filter(|value| !value.is_empty());
    let label = text("label").or_else(|| text("providerID"))?;
    let provider = label
        .split_once(" · ")
        .map_or(label, |(provider, _)| provider);
    let deadline = |key: &str| snapshot[key].as_u64().filter(|at| *at > now);
    let status = |message: String| {
        Some(LimitStatus {
            message,
            sign_in: false,
        })
    };
    if let Some(until) = deadline("pausedUntil") {
        return status(format!(
            "{provider} paused quota checks until {}.",
            time(until)
        ));
    }
    let windows = snapshot["windows"]
        .as_array()
        .is_some_and(|windows| !windows.is_empty());
    let next = deadline("nextCheckAt")
        .map(|at| format!(" Next check at {}.", time(at)))
        .unwrap_or_default();
    match text("status")? {
        "unauthorized" => Some(LimitStatus {
            message: format!("Sign in to {provider} to see limits"),
            sign_in: true,
        }),
        "unsupported" => status(format!(
            "{provider} does not provide limits for this account type."
        )),
        "stale" => {
            let outcome = if text("failure") == Some("timeout") {
                "timed out"
            } else {
                "failed"
            };
            let success = snapshot["updatedAt"]
                .as_u64()
                .filter(|at| *at > 0 && *at <= now);
            status(match success {
                Some(at) => format!(
                    "Last checked successfully at {}. The latest check {outcome}.{next}",
                    time(at)
                ),
                None => format!("The latest {provider} limits check {outcome}.{next}"),
            })
        }
        "error" => status(match text("message") {
            Some(cause) => format!("{provider} limits check failed: {cause}{next}"),
            None => format!("{provider} limits check failed.{next}"),
        }),
        "available"
            if !windows
                && matches!(text("source"), Some("response_headers" | "response_stream")) =>
        {
            status("Limits appear after the first response that includes quota data.".into())
        }
        "available" if !windows => status(format!(
            "{provider} reported no limit windows for this account."
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn time(at: u64) -> String {
        format!("t{at} UTC")
    }

    #[test]
    fn an_undo_or_redo_result_names_every_restored_and_every_kept_file() {
        let kept =
            json!({"file":"big.bin","reason":"it was changed after the turn, so it was kept"});
        let full = json!({"files":[{"file":"src/a.ts"}],"skipped":[kept]});
        assert_eq!(
            revert_report(true, &full),
            "Undone: src/a.ts. Not restored: big.bin (it was changed after the turn, so it was kept)."
        );
        assert_eq!(
            revert_report(false, &json!({"files":[{"file":"src/a.ts"},{"file":"b"}]})),
            "Redone: src/a.ts, b."
        );
        assert_eq!(
            revert_report(false, &json!({"files":[],"skipped":[kept]})),
            "Nothing was redone. Not restored: big.bin (it was changed after the turn, so it was kept)."
        );
        assert_eq!(
            revert_report(true, &json!({})),
            "Conversation undone. No files changed."
        );
    }

    #[test]
    fn price_coverage_counts_priced_requests_once_per_scope() {
        let family = json!({"costCoverage":{"pricedRequests":927,"unpricedRequests":3095}});
        assert_eq!(
            PriceCoverage::read(&family)
                .map(PriceCoverage::label)
                .as_deref(),
            Some("927 of 4,022 requests priced")
        );
        let one = json!({"costCoverage":{"pricedRequests":0,"unpricedRequests":1}});
        assert_eq!(
            PriceCoverage::read(&one)
                .map(PriceCoverage::label)
                .as_deref(),
            Some("No price for this request.")
        );
        let none = json!({"costCoverage":{"pricedRequests":0,"unpricedRequests":12}});
        assert_eq!(
            PriceCoverage::read(&none)
                .map(PriceCoverage::label)
                .as_deref(),
            Some("No prices for these 12 requests.")
        );
        let full = json!({"costCoverage":{"pricedRequests":3,"unpricedRequests":0}});
        assert_eq!(PriceCoverage::read(&full), None);
        assert_eq!(recorded("$167.65"), "$167.65 recorded");
        assert_eq!(
            updated("2027-01-15 08:00:00 UTC", true),
            "Updated 2027-01-15 08:00:00 UTC · Updating"
        );
    }

    #[test]
    fn provider_limit_status_follows_the_state_table() {
        let now = 10_000;
        let message = |snapshot: Value| {
            provider_limit_status(&snapshot, now, time).map(|status| status.message)
        };
        let sign_in = provider_limit_status(
            &json!({"label":"OpenAI · Pro","status":"unauthorized"}),
            now,
            time,
        )
        .unwrap();
        assert_eq!(sign_in.message, "Sign in to OpenAI to see limits");
        assert!(sign_in.sign_in);
        assert_eq!(
            message(json!({"label":"Z.ai","status":"unsupported"})).as_deref(),
            Some("Z.ai does not provide limits for this account type.")
        );
        assert_eq!(
            message(json!({"label":"Anthropic","status":"available","source":"response_headers","windows":[]}))
                .as_deref(),
            Some("Limits appear after the first response that includes quota data.")
        );
        assert_eq!(
            message(
                json!({"label":"Google","status":"stale","failure":"timeout","updatedAt":4_000,
                "nextCheckAt":12_000,"windows":[{}]})
            )
            .as_deref(),
            Some(
                "Last checked successfully at t4000 UTC. The latest check timed out. Next check at t12000 UTC."
            )
        );
        assert_eq!(
            message(json!({"label":"Google","status":"stale","updatedAt":4_000,"nextCheckAt":9_000,"windows":[{}]}))
                .as_deref(),
            Some("Last checked successfully at t4000 UTC. The latest check failed."),
            "a retry time shows only while the scheduler has one pending"
        );
        assert_eq!(
            message(
                json!({"label":"Codex","status":"available","pausedUntil":20_000,"windows":[{}]})
            )
            .as_deref(),
            Some("Codex paused quota checks until t20000 UTC.")
        );
        assert_eq!(
            message(json!({"label":"Codex","status":"available","windows":[{}]})),
            None
        );
    }
}

#[cfg(test)]
mod prompt_label_tests {
    use super::prompt_label;

    #[test]
    fn a_prompt_is_named_by_its_first_line_or_its_row_number() {
        assert_eq!(
            prompt_label(Some("\n Fix the build \nmore"), 3),
            "Fix the build"
        );
        assert_eq!(prompt_label(None, 3), "Prompt 3");
        assert_eq!(prompt_label(Some("  "), 1), "Prompt 1");
    }
}
