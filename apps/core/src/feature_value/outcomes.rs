use super::{FEATURES, Projection, count, row};
use std::{collections::BTreeMap, sync::LazyLock};
use ycoding_schema::{JsonObject, JsonValue, LosslessString, feature_value::Row};
use ycoding_store::{
    Snapshot,
    session::{AdmissionReceipt, Message, MessageTable, PendingTable, Task},
};

#[derive(Default)]
pub(super) struct Outcomes {
    admissions: OutcomesByState,
    tasks: OutcomesByState,
    tools: BTreeMap<&'static str, OutcomesByState>,
    actions: BTreeMap<&'static str, OutcomesByState>,
    routes: BTreeMap<&'static str, RouteOutcomes>,
}

#[derive(Default)]
struct RouteOutcomes {
    states: OutcomesByState,
    physical: u64,
    dispatched: u64,
    fallback: u64,
}

#[derive(Default)]
struct OutcomesByState {
    observations: u64,
    verified: u64,
    failed: u64,
    cancelled: u64,
    pending: u64,
    unknown: u64,
}

impl OutcomesByState {
    fn fill(&self, value: &mut Row) {
        value.observations = count(self.observations);
        value.pending = count(self.pending);
        value.unknown = count(self.unknown);
        if self.unknown > 0 {
            value.status = "partial".into();
        }
    }
}

fn text<'a>(object: &'a JsonObject, field: &str) -> Option<&'a str> {
    match object.get(&field.into())? {
        JsonValue::String(value) => value.as_str(),
        _ => None,
    }
}

static ACTIONS: LazyLock<BTreeMap<(&str, &str), &str>> = LazyLock::new(|| {
    FEATURES
        .iter()
        .filter(|(id, _)| id.starts_with("action."))
        .filter_map(|(&id, feature)| {
            let (name, value) = feature.trigger.split_once(' ')?;
            (!value.contains('.') && name != "decision").then_some(((name, value), id))
        })
        .collect()
});

fn action_id(name: &str, state: &JsonObject) -> Option<&'static str> {
    let field = match name {
        "image_gen" | "video_gen" | "interaction" => "operation",
        "goal" | "lsp" | "meeting" | "memory" | "project" | "session_control"
        | "subagent_control" | "subagent_report" | "worktree" => "action",
        _ => return None,
    };
    let JsonValue::Object(input) = state.get(&"input".into())? else {
        return None;
    };
    let value = text(input, field)?;
    ACTIONS.get(&(name, value)).copied()
}

impl Projection {
    pub(crate) fn admission(&mut self, snapshot: &Snapshot, receipt: &AdmissionReceipt) {
        if receipt.type_.as_str() != Some("user") {
            return;
        }
        self.observe(receipt.time_created);
        let totals = &mut self.outcomes.admissions;
        totals.observations += 1;
        let key = crate::session::key(&receipt.id);
        match snapshot.get::<MessageTable>(&key) {
            Ok(Some(message))
                if message.session_id == receipt.session_id
                    && message.type_ == receipt.type_
                    && message.seq > receipt.admitted_seq =>
            {
                totals.verified += 1
            }
            Ok(None)
                if snapshot.get::<PendingTable>(&key).is_ok_and(|pending| {
                    pending.is_some_and(|row| {
                        row.session_id == receipt.session_id
                            && row.type_ == receipt.type_
                            && row.admitted_seq == receipt.admitted_seq
                    })
                }) =>
            {
                totals.pending += 1
            }
            _ => totals.unknown += 1,
        }
    }

    pub(crate) fn task(&mut self, task: &Task) {
        self.observe(task.time_created);
        let totals = &mut self.outcomes.tasks;
        totals.observations += 1;
        match task.state.as_str() {
            Some("failed") => totals.failed += 1,
            Some("cancelled") => totals.cancelled += 1,
            Some("starting" | "running" | "waiting" | "paused" | "supervising" | "cancelling") => {
                totals.pending += 1
            }
            Some("completed") => {}
            _ => totals.unknown += 1,
        }
    }

    pub(crate) fn message(&mut self, message: &Message) {
        if message.type_.as_str() != Some("assistant") {
            return;
        }
        let JsonValue::Object(data) = &message.data else {
            return;
        };
        let Some(JsonValue::Array(parts)) = data.get(&"content".into()) else {
            return;
        };
        for part in parts {
            let JsonValue::Object(part) = part else {
                continue;
            };
            if text(part, "type") != Some("tool") {
                continue;
            }
            let (Some(name), Some(JsonValue::Object(state))) =
                (text(part, "name"), part.get(&"state".into()))
            else {
                continue;
            };
            if self.outcomes.tool(name, state) {
                self.observe(message.time_created);
            }
            if name == "execute"
                && let Some(JsonValue::Object(structured)) = state.get(&"structured".into())
                && let Some(JsonValue::Array(calls)) = structured.get(&"toolCalls".into())
            {
                for call in calls {
                    if let JsonValue::Object(call) = call
                        && let Some(name) = text(call, "name")
                        && text(call, "id").is_some()
                        && matches!(text(call, "status"), Some("completed" | "error"))
                    {
                        self.outcomes.tool(name, call);
                    }
                }
            }
        }
    }

    pub(crate) fn route(&mut self, request: &ycoding_store::resources::Request) {
        let Some(route) = request.route_id.as_str().filter(|name| name.len() <= 64) else {
            return;
        };
        let id = if route.starts_with("ai-sdk:") {
            "route.ai_sdk".to_owned()
        } else if route
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
        {
            format!("route.{}", route.replace('-', "_"))
        } else {
            return;
        };
        if let Some((&key, _)) = FEATURES.get_key_value(id.as_str()) {
            let Ok(attempts) = u64::try_from(request.attempts) else {
                self.skipped += 1;
                return;
            };
            let totals = self.outcomes.routes.entry(key).or_default();
            totals.states.observations += 1;
            totals.dispatched += u64::from(attempts > 0);
            totals.physical = totals.physical.saturating_add(attempts);
            totals.fallback += u64::from(request.continuation.as_str() == Some("fallback"));
            match request.outcome.as_ref().and_then(LosslessString::as_str) {
                Some("failed") => totals.states.failed += 1,
                Some("cancelled") => totals.states.cancelled += 1,
                Some("completed") => {}
                _ => totals.states.unknown += 1,
            }
        }
    }
}

impl Outcomes {
    fn tool(&mut self, name: &str, state: &JsonObject) -> bool {
        if name.len() > 64 {
            return false;
        }
        let id = format!("tool.{name}");
        let Some((&id, _)) = FEATURES.get_key_value(id.as_str()) else {
            return false;
        };
        let action = action_id(name, state);
        let status = text(state, "status");
        let command_failed = name == "shell"
            && matches!(state.get(&"structured".into()), Some(JsonValue::Object(fields))
            if matches!(fields.get(&"exit".into()), Some(JsonValue::Number(exit)) if *exit != 0.0)
                || matches!(fields.get(&"timeout".into()), Some(JsonValue::Bool(true))));
        for totals in std::iter::once(self.tools.entry(id).or_default())
            .chain(action.map(|key| self.actions.entry(key).or_default()))
        {
            totals.observations += 1;
            match status {
                Some("completed") if command_failed => totals.failed += 1,
                Some("completed") => {}
                Some("error") => totals.failed += 1,
                Some("running" | "streaming") => totals.pending += 1,
                _ => totals.unknown += 1,
            }
        }
        true
    }

    pub(super) fn append(self, rows: &mut Vec<Row>) -> Option<()> {
        if self.admissions.observations > 0 {
            let mut admission = row(
                "run.admission",
                "durable_transition",
                "admitted_user_input",
                "Verified = retained user message with the same Session and input ID, after admission. Missing or withdrawn inputs are not successes. This verifies promotion only.",
            )?;
            self.admissions.fill(&mut admission);
            admission.verified = count(self.admissions.verified);
            if self.admissions.unknown == 0 {
                admission.status = "measured".into();
            }
            rows.push(admission);
        }
        if self.tasks.observations > 0 {
            let mut task = row(
                "team.delegation",
                "observational",
                "child_task",
                "Retained child tasks. Completion does not establish that the parent integrated the result. Lost tasks have unknown outcomes.",
            )?;
            self.tasks.fill(&mut task);
            task.failed = count(self.tasks.failed);
            task.cancelled = count(self.tasks.cancelled);
            task.reason = Some("parent_acceptance_unobserved".into());
            rows.push(task);
        }
        for (id, totals) in self.routes {
            let mut route = row(
                id,
                "observational",
                "session_request",
                "Retained Session requests by selected route. Physical attempts include retries. Provider settlement does not verify delivery. Counts overlap backend accounting; no secondary charge.",
            )?;
            totals.states.fill(&mut route);
            route.physical = count(totals.physical);
            route.attempted = count(totals.dispatched);
            route.fallback = count(totals.fallback);
            if totals.states.unknown < totals.states.observations {
                route.failed = count(totals.states.failed);
                route.cancelled = count(totals.states.cancelled);
            }
            route.logical = route.observations;
            route.route = Some(if id == "route.ai_sdk" {
                "ai-sdk:*".into()
            } else {
                id.strip_prefix("route.")?.replace('_', "-").into()
            });
            rows.push(route);
        }
        for (id, totals) in self.tools.into_iter().chain(self.actions) {
            let mut tool = row(
                id,
                "observational",
                "tool_call",
                "Retained assistant calls, including nested settlements. Errors and shell failures are not task outcomes. An action is a subset of its tool.",
            )?;
            totals.fill(&mut tool);
            tool.failed = count(totals.failed);
            tool.reason = Some("downstream_use_unobserved".into());
            rows.push(tool);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::ObjectEncoder;

    fn lookup(tool: &str, key: &str, value: &str) -> Option<&'static str> {
        let input = ObjectEncoder::new().field(key, value).finish();
        let JsonValue::Object(state) = ObjectEncoder::new().field("input", &input).finish() else {
            unreachable!()
        };
        action_id(tool, &state)
    }

    #[test]
    fn paused_delegation_is_pending_not_unknown_or_finished() {
        use ycoding_schema::parse_json;
        use ycoding_store::session::Document;

        let mut projection = Projection::default();
        projection.task(&Task {
            session_id: "ses_child".into(),
            parent_id: "ses_parent".into(),
            parent_assistant_message_id: Some("msg_source".into()),
            tool_call_id: Some("call_launch".into()),
            source: Some(
                Document::new(
                    parse_json(
                        r#"{"type":"tool","messageID":"msg_source","callID":"call_launch"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            ),
            invocation_id: Some("call_launch".into()),
            input_id: "msg_work".into(),
            description: "Review".into(),
            agent: "build".into(),
            model: Document::new(parse_json(r#"{"providerID":"test","id":"test"}"#).unwrap())
                .unwrap(),
            prompt_digest: "0".repeat(64).into(),
            background: 1,
            delivery: "steer".into(),
            state: "paused".into(),
            progress: None,
            progress_time: None,
            question_id: None,
            question: None,
            question_data: None,
            question_time: None,
            usage_anchor: None,
            attempt_started: 0,
            owner_pid: None,
            owner_started: None,
            revision: 3,
            time_created: 1,
            time_updated: 2,
        });
        let mut rows = Vec::new();
        projection.outcomes.append(&mut rows).unwrap();
        assert_eq!(rows.len(), 1);
        let child = &rows[0];
        assert_eq!(child.id.as_str(), Some("team.delegation"));
        assert_eq!(child.observations, count(1));
        assert_eq!(child.pending, count(1));
        assert_eq!(child.unknown, count(0));
        assert_eq!(child.cancelled, count(0));
        assert_eq!(child.failed, count(0));
        assert_eq!(child.verified, None);
    }

    #[test]
    fn action_labels_match_literal_inventory_triggers_not_ids_or_facets() {
        assert_eq!(ACTIONS.len(), 99);
        assert_eq!(
            lookup("memory", "action", "model-install"),
            Some("action.memory.model_install")
        );
        assert_eq!(lookup("memory", "action", "model_install"), None);
        for (id, feature) in FEATURES.iter().filter(|(id, _)| id.starts_with("action.")) {
            let (name, value) = feature.trigger.split_once(' ').unwrap();
            let action = lookup(name, "action", value);
            let operation = lookup(name, "operation", value);
            let expected = match name {
                "decision" => (None, None),
                "interaction" if value.contains('.') => (None, None),
                "interaction" | "image_gen" | "video_gen" => (None, Some(*id)),
                _ => (Some(*id), None),
            };
            assert_eq!((action, operation), expected, "{id}");
        }
    }
}
