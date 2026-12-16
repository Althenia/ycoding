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
