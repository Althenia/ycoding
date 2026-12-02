use serde_json::Value;
use std::collections::BTreeMap;

const STEP: &str = "session.lifecycle.recorded";

enum EventKind {
    Step,
    Evaluated,
    Proposed,
    Composed,
    Probed,
    Adopted,
    RolledBack,
    Reflected,
}

fn event_kind(kind: &str) -> Option<EventKind> {
    match kind {
        STEP => Some(EventKind::Step),
        "session.harness.evaluated" => Some(EventKind::Evaluated),
        "session.harness.proposed" => Some(EventKind::Proposed),
        "session.harness.composed" => Some(EventKind::Composed),
        "session.harness.probed" => Some(EventKind::Probed),
        "session.harness.adopted" => Some(EventKind::Adopted),
        "session.harness.rolled-back" => Some(EventKind::RolledBack),
        "session.harness.reflected" => Some(EventKind::Reflected),
        _ => None,
    }
}

pub fn is_event(kind: &str) -> bool {
    event_kind(kind).is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    Continue,
    Recover,
    Complete,
}

impl Decision {
    fn read(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "continue" => Some(Self::Continue),
            "recover" => Some(Self::Recover),
            "complete" => Some(Self::Complete),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Continue => "continue",
            Self::Recover => "recover",
            Self::Complete => "complete",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Basis {
    ToolResults,
    Answered,
    Truncated,
    Silent,
    Unsettled,
}

impl Basis {
    fn read(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "tool_results" => Some(Self::ToolResults),
            "answered" => Some(Self::Answered),
            "truncated" => Some(Self::Truncated),
            "silent" => Some(Self::Silent),
            "unsettled" => Some(Self::Unsettled),
            _ => None,
        }
    }

    fn ending(self) -> &'static str {
        match self {
            Self::ToolResults => "tool results",
            Self::Answered => "answered",
            Self::Truncated => "output limit reached",
            Self::Silent => "no reply",
            Self::Unsettled => "no finish reason",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub id: String,
    pub created: f64,
    step: f64,
    decision: Decision,
    basis: Basis,
    recovery: bool,
    recalled: bool,
}

impl Step {
    fn read(id: &str, created: f64, data: &Value) -> Option<Self> {
        Some(Self {
            id: id.into(),
            created,
            step: count(&data["step"])?,
            decision: Decision::read(&data["decision"])?,
            basis: Basis::read(&data["basis"])?,
            recovery: data["recovery"].as_bool()?,
            recalled: data["recalled"].as_bool()?,
        })
    }

    fn visible(&self) -> bool {
        self.decision == Decision::Recover
            || (self.decision == Decision::Complete && self.basis != Basis::Answered)
    }

    pub fn title(&self) -> &'static str {
        if self.decision == Decision::Recover {
            "Retried for a reply"
        } else if self.basis == Basis::Truncated {
            "Stopped at the output limit"
        } else {
            "Ended without a reply"
        }
    }

    pub fn metadata(&self) -> String {
        format!("step {} · {}", self.step, self.basis.ending())
    }

    pub fn details(&self) -> [(&'static str, String); 5] {
        let yes_no = |value| if value { "yes" } else { "no" };
        [
            ("step", self.step.to_string()),
            ("decision", self.decision.label().into()),
            ("ending", self.basis.ending().into()),
            ("recovery step", yes_no(self.recovery).into()),
            ("recall injected", yes_no(self.recalled).into()),
        ]
    }
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn count(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0 && value.fract() == 0.0)
}

fn valid_harness(kind: EventKind, data: &Value) -> bool {
    let has_text = |key| text(&data[key]).is_some();
    let has_count = |key| count(&data[key]).is_some();
    match kind {
        EventKind::Evaluated => {
            has_text("stage")
                && has_text("mode")
                && has_count("signals")
                && data["insufficient"].is_boolean()
        }
        EventKind::Proposed => has_count("candidates"),
        EventKind::Composed => has_count("kept") && has_count("dropped"),
        EventKind::Probed => {
            has_text("candidate")
                && has_text("outcome")
                && has_count("tokens")
                && has_count("latencyMs")
        }
        EventKind::Adopted => has_text("version") && has_text("parent"),
        EventKind::RolledBack => has_text("from") && has_text("to"),
        EventKind::Reflected => data["experiences"]
            .as_array()
            .is_some_and(|items| items.iter().all(|item| text(item).is_some())),
        EventKind::Step => false,
    }
}

pub fn visible_steps(events: &[Value]) -> Vec<Step> {
    let mut by_id = BTreeMap::new();
    for event in events {
        let (Some(id), Some(created), Some(kind)) = (
            text(&event["id"]),
            event["created"].as_f64(),
            text(&event["type"]).and_then(event_kind),
        ) else {
            continue;
        };
        let data = &event["data"];
        if matches!(kind, EventKind::Step) {
            if let Some(step) = Step::read(id, created, data) {
                by_id.insert(id, step.visible().then_some(step));
            }
        } else if valid_harness(kind, data) {
            by_id.insert(id, None);
        }
    }
    let mut visible: Vec<_> = by_id.into_values().flatten().collect();
    visible.sort_by(|a, b| {
        a.created
            .total_cmp(&b.created)
            .then_with(|| a.id.cmp(&b.id))
    });
    visible
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(id: &str, created: f64, step: f64, decision: &str, basis: &str) -> Value {
        json!({"type":STEP,"id":id,"created":created,"data":{"step":step,"decision":decision,"basis":basis,"recovery":false,"recalled":true}})
    }

    #[test]
    fn lifecycle_projection_keeps_latest_valid_step_and_hides_routine_or_harness_outcomes() {
        let entries = visible_steps(&[
            step("recover", 20.0, 1.0, "recover", "unsettled"),
            step("ending", 10.0, 3.0, "complete", "truncated"),
            step("recover", 30.0, 2.0, "recover", "silent"),
            step("recover", 30.0, 1.5, "recover", "silent"),
            step("answered", 5.0, 3.0, "recover", "silent"),
            step("answered", 5.0, 3.0, "complete", "answered"),
            step("routine", 25.0, 4.0, "continue", "tool_results"),
            step("now-harness", 25.0, 4.0, "recover", "silent"),
            json!({"type":"session.harness.proposed","id":"now-harness","created":32,"data":{"candidates":2}}),
            json!({"type":"session.harness.reflected","id":"recover","created":31,"data":{"experiences":[12]}}),
            step("unsettled", 40.0, 4.0, "complete", "unsettled"),
        ]);
        assert_eq!(
            entries
                .iter()
                .map(|entry| (entry.id.as_str(), entry.title(), entry.metadata()))
                .collect::<Vec<_>>(),
            [
                (
                    "ending",
                    "Stopped at the output limit",
                    "step 3 · output limit reached".into()
                ),
                ("recover", "Retried for a reply", "step 2 · no reply".into()),
                (
                    "unsettled",
                    "Ended without a reply",
                    "step 4 · no finish reason".into()
                ),
            ]
        );
        assert_eq!(
            entries[1].details(),
            [
                ("step", "2".into()),
                ("decision", "recover".into()),
                ("ending", "no reply".into()),
                ("recovery step", "no".into()),
                ("recall injected", "yes".into()),
            ]
        );
    }
}
