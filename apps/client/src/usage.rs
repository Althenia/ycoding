use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    Unreported,
    Partial { reported: u64, total: u64 },
    Complete,
}

pub fn coverage(report: &Value) -> Option<Coverage> {
    let total = report["logical"].as_u64()?;
    let reported = report["usageReportedRequests"].as_u64()?;
    match (reported, total) {
        (_, 0) => None,
        (0, _) => Some(Coverage::Unreported),
        (reported, total) if reported < total => Some(Coverage::Partial { reported, total }),
        _ => Some(Coverage::Complete),
    }
}

impl Coverage {
    pub fn note(self) -> Option<String> {
        match self {
            Self::Unreported => Some("Responses in this scope did not include token counts".into()),
            Self::Partial { reported, total } => Some(format!(
                "Token counts from {reported} of {total} responses; totals are lower bounds"
            )),
            Self::Complete => None,
        }
    }
}

pub fn cache_hit(total: &Value) -> String {
    let tokens = &total["tokens"];
    let cache = &tokens["cache"];
    let unknown = || "not reported".to_owned();
    let (Some(read), Some(uncached), Some(covered)) = (
        cache["read"].as_f64(),
        tokens["input"].as_f64(),
        total["cacheReportedInput"].as_f64(),
    ) else {
        return unknown();
    };
    let input = match cache.get("write") {
        None if total["cacheWriteReported"] != true => uncached + read,
        Some(value) => match value.as_f64() {
            Some(written) if written >= 0. => uncached + read + written,
            _ => return unknown(),
        },
        _ => return unknown(),
    };
    let usage = coverage(total);
    if usage == Some(Coverage::Unreported)
        || read < 0.
        || uncached < 0.
        || !input.is_finite()
        || covered <= 0.
        || covered < read
        || covered > input
    {
        return unknown();
    }
    let partial = covered < input
        || total["cacheReadReported"] == false
        || matches!(usage, Some(Coverage::Partial { .. }));
    let percent = (read / covered * 100.).round() as u8;
    if partial {
        format!("{percent}% · incomplete")
    } else {
        format!("{percent}%")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cache_accounting_native_labels_require_covered_input_not_context() {
        let mut total = json!({"logical":2,"usageReportedRequests":2,"cacheReportedInput":100,
            "context":{"total":800}, "tokens":{"input":30,"output":400,"reasoning":250,
                "cache":{"read":50,"write":20}}});
        assert_eq!(cache_hit(&total), "50%");
        total["cacheReadReported"] = json!(false);
        assert_eq!(cache_hit(&total), "50% · incomplete");
        total["cacheReadReported"] = json!(true);
        total["usageReportedRequests"] = json!(1);
        assert_eq!(cache_hit(&total), "50% · incomplete");
        total["usageReportedRequests"] = json!(0);
        assert_eq!(cache_hit(&total), "not reported");
    }

    #[test]
    fn cache_accounting_native_labels_keep_legacy_subsets_and_reject_impossible_rates() {
        let mut total = json!({"tokens":{"input":100,"cache":{"read":1,"write":0}}});
        for (input, label) in [
            (None, "not reported"),
            (Some(-1), "not reported"),
            (Some(0), "not reported"),
            (Some(8), "13% · incomplete"),
            (Some(101), "1%"),
            (Some(102), "not reported"),
        ] {
            total["cacheReportedInput"] = json!(input);
            assert_eq!(cache_hit(&total), label, "{total}");
        }
        total["cacheReportedInput"] = json!(100);
        for (read, label) in [
            (None, "not reported"),
            (Some(-1), "not reported"),
            (Some(0), "0%"),
            (Some(101), "not reported"),
        ] {
            total["tokens"]["cache"]["read"] = json!(read);
            assert_eq!(cache_hit(&total), label, "{total}");
        }
    }
}
