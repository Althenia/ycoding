use crate::{
    dialog::{self, CompactOption, CompactPanel},
    terminal, wire,
};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HistoryState {
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub root_session_id: Option<String>,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub id: String,
    pub outcome: String,
    pub source: Option<String>,
    pub timestamp_ms: Option<u64>,
    pub scope: String,
    pub rules: Vec<String>,
    pub detail: Option<String>,
}

impl HistoryState {
    pub(crate) fn begin_load(&mut self) {
        self.loading = true;
        self.error = None;
    }

    pub(crate) fn settle(&mut self, result: Result<Value, String>) {
        self.loading = false;
        match result {
            Ok(payload) => {
                let data = payload
                    .get("data")
                    .filter(|value| value.is_object())
                    .unwrap_or(&payload);
                match parse_status(data) {
                    Ok((root, entries)) => {
                        self.loaded = true;
                        self.root_session_id = root;
                        self.entries = entries;
                        self.error = None;
                    }
                    Err(message) => {
                        self.loaded = false;
                        self.root_session_id = None;
                        self.entries.clear();
                        self.error = Some(message.into());
                    }
                }
            }
            Err(error) => {
                self.error = Some(terminal::safe(&error));
            }
        }
    }
}

pub(crate) fn parse_status(data: &Value) -> Result<(Option<String>, Vec<Entry>), &'static str> {
    if !data.is_object() {
        return Err("Decision history missing from status response");
    }
    let Some(decisions) = data.get("decisions").and_then(Value::as_array) else {
        return Err("Decision history missing from status response");
    };
    let root = wire::field(data, "rootSessionID").map(terminal::safe);
    let mut entries = Vec::new();
    for item in decisions {
        if let Some(entry) = parse_decision(item) {
            entries.push(entry);
        }
    }
    if let Some(dismissals) = data.get("dismissals").and_then(Value::as_array) {
        for item in dismissals {
            if let Some(entry) = parse_dismissal(item) {
                entries.push(entry);
            }
        }
    }
    entries.sort_by(|left, right| {
        right
            .timestamp_ms
            .cmp(&left.timestamp_ms)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok((root, entries))
}

fn parse_decision(item: &Value) -> Option<Entry> {
    if !item.is_object() {
        return None;
    }
    let id = wire::field(item, "requestID")
        .map(terminal::safe)
        .unwrap_or_else(|| "unknown".into());
    let scope = wire::field(item, "sessionID")
        .map(terminal::safe)
        .unwrap_or_else(|| "unknown".into());
    let timestamp_ms = item.get("created").and_then(Value::as_u64);
    let reason = wire::field(item, "reason").filter(|value| !value.trim().is_empty());
    let reply = wire::field(item, "reply");
    let outcome = format_outcome(reply, reason);
    let source = if reason.is_some() {
        None
    } else {
        Some(format_decided_by(wire::field(item, "decidedBy")))
    };
    let rules = item
        .get("ruleIDs")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(terminal::safe)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut details = Vec::new();
    if let Some(authority) = wire::field(item, "authority") {
        details.push(format!("authority {}", terminal::safe(authority)));
    }
    if let Some(choice) = wire::field(item, "choice") {
        details.push(format!("choice {}", terminal::safe(choice)));
    }
    if let Some(confidence) = item
        .get("confidence")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
    {
        details.push(format!(
            "confidence {}%",
            (confidence * 100.0).round() as i64
        ));
    }
    if let Some(tool) = format_tool_source(item.get("source")) {
        details.push(tool);
    }
    Some(Entry {
        id,
        outcome,
        source,
        timestamp_ms,
        scope,
        rules,
        detail: (!details.is_empty()).then(|| details.join(" · ")),
    })
}

fn parse_dismissal(item: &Value) -> Option<Entry> {
    if !item.is_object() {
        return None;
    }
    let id = wire::field(item, "eventID")
        .map(terminal::safe)
        .unwrap_or_else(|| "unknown".into());
    let scope = wire::field(item, "sessionID")
        .map(terminal::safe)
        .unwrap_or_else(|| "unknown".into());
    let timestamp_ms = item.get("created").and_then(Value::as_u64);
    let rules = wire::field(item, "ruleID")
        .map(|rule| vec![terminal::safe(rule)])
        .unwrap_or_default();
    let mut details = Vec::new();
    if let Some(confidence) = item
        .get("confidence")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
    {
        details.push(format!(
            "confidence {}%",
            (confidence * 100.0).round() as i64
        ));
    }
    if let Some(tool) = format_tool_source(item.get("source")) {
        details.push(tool);
    }
    Some(Entry {
        id,
        outcome: "dismissed".into(),
        source: Some("Rule dismissal".into()),
        timestamp_ms,
        scope,
        rules,
        detail: (!details.is_empty()).then(|| details.join(" · ")),
    })
}

pub(crate) fn format_decided_by(decided_by: Option<&str>) -> String {
    match decided_by {
        Some("manual") => "Manual".into(),
        Some("decision-model") => "Automatic · decision model".into(),
        Some("coordinator") => "Coordinator".into(),
        _ => "Decision maker unrecorded".into(),
    }
}

pub(crate) fn format_outcome(reply: Option<&str>, reason: Option<&str>) -> String {
    match reason {
        Some("expired") => return "expired".into(),
        Some("cancelled") => return "cancelled".into(),
        Some(other) if !other.trim().is_empty() => {
            return format!("closed ({})", terminal::safe(other));
        }
        _ => {}
    }
    match reply {
        Some("once") => "allowed once".into(),
        Some("always") => "allowed for Session".into(),
        Some("reject") => "denied".into(),
        Some(other) if !other.trim().is_empty() => terminal::safe(other),
        _ => "outcome unknown".into(),
    }
}

fn format_tool_source(source: Option<&Value>) -> Option<String> {
    let source = source?.as_object()?;
    let parts = ["tool", "callID", "messageID"]
        .into_iter()
        .filter_map(|key| {
            source
                .get(key)
                .and_then(Value::as_str)
                .map(|value| format!("{key} {}", terminal::safe(value)))
        })
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub(crate) fn format_timestamp(timestamp_ms: Option<u64>) -> String {
    let Some(timestamp_ms) = timestamp_ms else {
        return "Time unrecorded".into();
    };
    let total_secs = timestamp_ms / 1000;
    let secs = total_secs % 60;
    let mins = (total_secs / 60) % 60;
    let hours = (total_secs / 3600) % 24;
    let days = total_secs / 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    format!("{year:04}-{month:02}-{day:02} {hours:02}:{mins:02}:{secs:02}Z")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

pub(crate) const TITLE: &str = "Decision history";
pub(crate) const FOOTER: &str =
    "↑↓ select · PgUp/PgDn page · Home/End jump · r refresh · Esc close";

pub(crate) fn empty_message(state: &HistoryState) -> &str {
    if state.loading {
        "Loading decision history…"
    } else if let Some(error) = &state.error {
        error.as_str()
    } else if !state.loaded {
        "Decision history has not been read yet"
    } else {
        "No decision history recorded"
    }
}

fn format_entry(entry: &Entry) -> (String, String, String) {
    let mut letters = entry.outcome.chars();
    let outcome = letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect::<String>())
        .unwrap_or_default();
    let title = if entry.rules.is_empty() {
        outcome
    } else {
        format!("{outcome} · {}", entry.rules.join(", "))
    };
    let source = entry.source.as_deref().unwrap_or("did not run");
    let mut detail_parts = vec![entry.id.clone(), format!("scope {}", entry.scope)];
    if let Some(detail) = &entry.detail {
        detail_parts.push(detail.clone());
    }
    (
        title,
        format!("{source} · {}", format_timestamp(entry.timestamp_ms)),
        detail_parts.join(" · "),
    )
}

pub(crate) fn frame_lines(
    state: &HistoryState,
    selected: usize,
    room: usize,
) -> Vec<(String, bool)> {
    if room == 0 {
        return Vec::new();
    }
    let mut rows = vec![(TITLE.to_owned(), true)];
    if let Some(root) = &state.root_session_id {
        rows.push((format!("Scope family: {root}"), false));
    }
    if state.error.is_some() && !state.entries.is_empty() {
        rows.push((
            format!(
                "Refresh failed: {}",
                state.error.as_deref().unwrap_or_default()
            ),
            false,
        ));
    }
    if state.entries.is_empty() {
        rows.push((empty_message(state).to_owned(), false));
        rows.truncate(room);
        return rows;
    }
    let available = room.saturating_sub(rows.len());
    if available == 0 {
        rows.truncate(room);
        return rows;
    }
    let current = selected.min(state.entries.len() - 1);
    let start = current.saturating_sub(available.saturating_sub(1));
    for (index, entry) in state.entries.iter().enumerate().skip(start).take(available) {
        let (title, timestamp, detail) = format_entry(entry);
        let prefix = if index == current { "› " } else { "  " };
        rows.push((
            format!("{prefix}{title} · {timestamp} · {detail}"),
            index == current,
        ));
    }
    rows.truncate(room);
    rows
}

pub(crate) fn panel(state: &HistoryState, selected: usize, size: (usize, usize)) -> CompactPanel {
    let room = dialog::compact_geometry(size)
        .2
        .saturating_sub(dialog::INSET_RIGHT + 7);
    let options = state
        .entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let (title, timestamp, reference) = format_entry(entry);
            let detail = if index == selected.min(state.entries.len() - 1) {
                Some(reference)
            } else {
                summary(entry)
            };
            let width = terminal::cell_width(&title);
            if width + 1 + terminal::cell_width(&timestamp) <= room {
                return CompactOption {
                    title,
                    description: Some(timestamp),
                    value: None,
                    detail,
                };
            }
            let (title, rules) = match title.split_once(" · ") {
                Some((outcome, rules)) if width > room => {
                    (outcome.to_owned(), format!("{rules}\n"))
                }
                _ => (title, String::new()),
            };
            CompactOption {
                title,
                description: None,
                value: None,
                detail: Some(match detail {
                    Some(detail) => format!("{rules}{timestamp}\n{detail}"),
                    None => format!("{rules}{timestamp}"),
                }),
            }
        })
        .collect::<Vec<_>>();
    let empty = empty_message(state);
    let mut footer = Vec::new();
    if let Some(root) = &state.root_session_id {
        footer.push(format!("Scope family: {root}"));
    }
    if state.error.is_some() && !state.entries.is_empty() {
        footer.push(format!(
            "Refresh failed: {}",
            state.error.as_deref().unwrap_or_default()
        ));
    }
    footer.push(FOOTER.into());
    let mut panel = dialog::compact_panel(
        TITLE,
        &options,
        if options.is_empty() {
            usize::MAX
        } else {
            selected.min(options.len() - 1)
        },
        empty,
        &footer,
        size,
    );
    for line in &mut panel.panel.lines {
        for (span, _) in &mut line.spans {
            if span.foreground_color == Some(crate::chrome::WARNING) {
                span.foreground_color = Some(dialog::SUBDUED);
            }
        }
    }
    panel
}

fn summary(entry: &Entry) -> Option<String> {
    let parts = entry
        .detail
        .as_deref()?
        .split(" · ")
        .filter(|part| !part.starts_with("callID ") && !part.starts_with("messageID "))
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maker_labels_match_web_and_closed_rows_omit_maker() {
        assert_eq!(format_decided_by(Some("manual")), "Manual");
        assert_eq!(
            format_decided_by(Some("decision-model")),
            "Automatic · decision model"
        );
        assert_eq!(format_decided_by(Some("coordinator")), "Coordinator");
        assert_eq!(
            format_decided_by(Some("future-source")),
            "Decision maker unrecorded"
        );
        assert_eq!(format_decided_by(None), "Decision maker unrecorded");

        let mut state = HistoryState::default();
        state.settle(Ok(json!({
            "data": {
                "rootSessionID": "ses_root",
                "decisions": [
                    {
                        "sessionID": "ses_a",
                        "created": 1_766_300_400_000u64,
                        "requestID": "grq_exp",
                        "reply": "reject",
                        "reason": "expired",
                        "decidedBy": "manual"
                    },
                    {
                        "sessionID": "ses_b",
                        "created": 1_766_300_300_000u64,
                        "requestID": "grq_can",
                        "reply": "reject",
                        "reason": "cancelled",
                        "decidedBy": "decision-model"
                    },
                    {
                        "sessionID": "ses_c",
                        "requestID": "grq_no_ts",
                        "reply": "once",
                        "decidedBy": "coordinator"
                    }
                ]
            }
        })));
        assert!(state.loaded);
        assert_eq!(state.entries.len(), 3);
        assert_eq!(state.entries[0].id, "grq_exp");
        assert_eq!(state.entries[0].source, None);
        assert_eq!(state.entries[0].outcome, "expired");
        assert_eq!(state.entries[1].id, "grq_can");
        assert_eq!(state.entries[1].source, None);
        assert_eq!(state.entries[1].outcome, "cancelled");
        assert_eq!(state.entries[2].id, "grq_no_ts");
        assert_eq!(state.entries[2].source.as_deref(), Some("Coordinator"));
        assert_eq!(state.entries[2].timestamp_ms, None);
        assert_eq!(format_timestamp(None), "Time unrecorded");
        assert_eq!(format_timestamp(Some(0)), "1970-01-01 00:00:00Z");
    }

    #[test]
    fn missing_history_is_distinct_from_empty_and_sanitizes_control_sequences() {
        let mut unread = HistoryState::default();
        assert!(!unread.loaded);
        unread.settle(Ok(json!({ "data": { "rootSessionID": "ses_root" } })));
        assert!(!unread.loaded);
        assert_eq!(
            unread.error.as_deref(),
            Some("Decision history missing from status response")
        );

        let mut empty = HistoryState::default();
        empty.settle(Ok(
            json!({ "data": { "rootSessionID": "ses_root", "decisions": [] } }),
        ));
        assert!(empty.loaded);
        assert!(empty.error.is_none());
        assert!(empty.entries.is_empty());

        let mut dirty = HistoryState::default();
        dirty.settle(Ok(json!({
            "rootSessionID": "ses_\u{1b}[31mroot",
            "decisions": [{
                "sessionID": "ses_\u{1b}]0;evil\u{7}",
                "created": 1_766_300_400_000u64,
                "requestID": "grq_\u{1b}[2J",
                "reply": "reject",
                "decidedBy": "\u{1b}[32mweird",
                "ruleIDs": ["rule_\u{1b}x"]
            }]
        })));
        let rendered = panel(&dirty, 0, (110, 40));
        let text = rendered
            .panel
            .lines
            .iter()
            .flat_map(|line| {
                std::iter::once(line.text.as_str())
                    .chain(line.spans.iter().map(|(_, text)| text.as_str()))
            })
            .collect::<String>();
        assert!(!text.contains('\u{1b}'));
        assert!(!text.contains('\u{7}'));
    }
}
