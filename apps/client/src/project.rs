use serde_json::Value;
use ycoding_schema::{DomainDecode, LosslessString, coordination::Continuity};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Brief {
    pub outcome: String,
    pub next: String,
    pub revision: String,
    pub truncated: bool,
    pub sections: Vec<Section>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub title: &'static str,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub text: String,
    pub detail: Option<String>,
    pub session_id: Option<String>,
}

pub fn inbox(detail: &Value) -> Vec<Entry> {
    std::iter::once(&detail["master"])
        .chain(detail["members"].as_array().into_iter().flatten())
        .flat_map(|participant| {
            participant["pending"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(move |request| {
                    let session = participant["sessionID"].as_str()?;
                    let title = participant["title"]
                        .as_str()
                        .filter(|title| !title.is_empty())
                        .unwrap_or(session);
                    let kind = request["kind"].as_str()?;
                    let summary = request["summary"].as_str()?;
                    Some(Entry {
                        text: format!("{title} · {kind}: {summary}"),
                        detail: request["requestSessionID"]
                            .as_str()
                            .filter(|source| *source != session)
                            .map(|source| format!("From {source}")),
                        session_id: Some(session.to_owned()),
                    })
                })
        })
        .collect()
}

fn text(value: &LosslessString) -> &str {
    value.as_str().expect("decoded from UTF-8 JSON")
}

fn utc_minute(milliseconds: u64) -> String {
    let days = (milliseconds / 86_400_000) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = era * 400 + year_of_era + i64::from(month <= 2);
    let minutes = milliseconds / 60_000 % 1_440;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        minutes / 60,
        minutes % 60
    )
}

impl Brief {
    pub fn parse(
        data: &Value,
        group_id: &str,
        master_session_id: &str,
        group_revision: u64,
        active: bool,
    ) -> Result<Self, &'static str> {
        let json =
            ycoding_schema::parse_json(&data.to_string()).map_err(|_| "Invalid Project brief")?;
        let snapshot = Continuity::decode(&json).map_err(|_| "Invalid Project brief")?;
        if text(snapshot.group_id.as_lossless()) != group_id
            || text(snapshot.master_session_id.as_lossless()) != master_session_id
            || snapshot.group_revision.get() as u64 != group_revision
            || snapshot.active != active
        {
            return Err("Project changed while loading the brief");
        }
        if !snapshot.changed || snapshot.revision.is_empty() {
            return Err("Expected a full Project brief");
        }
        let mut priorities = Vec::new();
        let mut responsibilities = Vec::new();
        let mut verified = Vec::new();
        let mut context = Vec::new();
        for item in &snapshot.outcomes {
            let state = text(&item.state);
            let kind = text(&item.kind);
            let mut detail = vec![format!("Acceptance: {}", text(&item.acceptance))];
            if let Some(evidence) = &item.evidence {
                detail.push(format!("Evidence: {}", text(evidence)));
            }
            if !item.depends_on_task_ids.is_empty() {
                let ids = item
                    .depends_on_task_ids
                    .iter()
                    .map(|id| text(id.as_lossless()))
                    .collect::<Vec<_>>();
                detail.push(format!("Depends on {}", ids.join(", ")));
            }
            if let Some(due) = item.next_due_at {
                detail.push(format!("Due {}", utc_minute(due.get() as u64)));
            }
            detail.push(format!(
                "{kind} {} · revision {} · occurrence {}",
                text(&item.work_id),
                item.revision.get(),
                item.occurrence.get()
            ));
            if let Some(task) = &item.task_id {
                detail.push(format!("Task {}", text(task.as_lossless())));
            }
            if let Some(owner) = &item.owner_session_id {
                detail.push(format!("Owner {}", text(owner.as_lossless())));
            }
            let entries = match state {
                "verified" => &mut verified,
                "cancelled" => &mut context,
                "watching" | "scheduled" => &mut responsibilities,
                _ => &mut priorities,
            };
            entries.push(Entry {
                text: format!(
                    "{} · {state} · priority {}",
                    text(&item.objective),
                    item.priority.get()
                ),
                detail: Some(detail.join(" · ")),
                session_id: item
                    .session_id
                    .as_ref()
                    .map(|id| text(id.as_lossless()).to_owned()),
            });
        }
        for worker in &snapshot.workers {
            let id = text(worker.session_id.as_lossless());
            let mut states = vec![id, text(&worker.state)];
            for (flag, label) in [
                (worker.pending, "pending"),
                (worker.uncertain, "uncertain"),
                (worker.stopped, "stopped"),
            ] {
                if flag && !states.contains(&label) {
                    states.push(label);
                }
            }
            let mut detail = Vec::new();
            if let Some(note) = &worker.note {
                detail.push(text(note).to_owned());
            }
            if let Some(task) = &worker.task_id {
                detail.push(format!("Task {}", text(task.as_lossless())));
            }
            if let Some(owner) = &worker.owner_session_id {
                detail.push(format!("Owner {}", text(owner.as_lossless())));
            }
            responsibilities.push(Entry {
                text: states.join(" · "),
                detail: (!detail.is_empty()).then(|| detail.join(" · ")),
                session_id: Some(id.to_owned()),
            });
        }
        let decisions = snapshot
            .decisions
            .iter()
            .map(|decision| {
                let mut detail = vec![format!("Revision {}", decision.revision.get())];
                if let Some(previous) = decision.supersedes {
                    detail.push(format!("Supersedes revision {}", previous.get()));
                }
                if let Some(work) = &decision.work_id {
                    detail.push(format!("Work {}", text(work)));
                }
                Entry {
                    text: format!("{}: {}", text(&decision.key), text(&decision.value)),
                    detail: Some(detail.join(" · ")),
                    session_id: None,
                }
            })
            .collect();
        let revision = text(&snapshot.revision).to_owned();
        context.push(Entry {
            text: format!("Project {group_id} · revision {group_revision}"),
            detail: Some(format!("Master {master_session_id} · snapshot {revision}")),
            session_id: None,
        });
        let sections = [
            ("Priorities & blocks", priorities),
            ("Responsibilities", responsibilities),
            ("Verified results", verified),
            ("Recorded decisions", decisions),
            ("Context", context),
        ]
        .into_iter()
        .map(|(title, entries)| Section { title, entries })
        .collect();
        let (outcome, next) = match snapshot.outcomes.first() {
            Some(item) => (
                text(&item.objective),
                "Review acceptance in the Master conversation.",
            ),
            None => (
                "No outcome reported",
                "Describe the outcome in the Master conversation.",
            ),
        };
        Ok(Self {
            outcome: outcome.to_owned(),
            next: next.to_owned(),
            revision,
            truncated: snapshot.truncated,
            sections,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data() -> Value {
        json!({
            "groupID":"cgrp_demo", "masterSessionID":"ses_master", "groupRevision":4,
            "active":false, "revision":"rev_123", "truncated":true, "changed":true,
            "outcomes":[
                {"workID":"docs", "kind":"assignment", "objective":"Publish the guide", "acceptance":"Links work", "state":"blocked", "priority":9,"revision":4,"occurrence":1,"dependsOnTaskIDs":["msg_build"], "evidence":"Missing preview"},
                {"workID":"test", "kind":"assignment", "objective":"Run tests", "acceptance":"All pass", "state":"review", "priority":1,"revision":3,"occurrence":2,"dependsOnTaskIDs":[], "sessionID":"ses_build","taskID":"msg_tests"},
                {"workID":"build", "kind":"assignment", "objective":"Build", "acceptance":"It compiles", "state":"verified", "priority":2,"revision":2,"occurrence":1,"dependsOnTaskIDs":[], "taskID":"msg_build", "evidence":"Build passed"}
            ],
            "workers":[{"sessionID":"ses_build", "ownerSessionID":"ses_supervisor", "state":"waiting", "pending":true,"uncertain":true,"stopped":false, "note":"Check build"}],
            "decisions":[{"key":"format", "value":"Markdown", "revision":3,"workID":"docs"}]
        })
    }

    #[test]
    fn brief_preserves_reported_order_evidence_and_uncertainty() {
        let brief = Brief::parse(&data(), "cgrp_demo", "ses_master", 4, false).unwrap();
        assert_eq!(brief.outcome, "Publish the guide");
        assert!(brief.truncated);
        assert_eq!(brief.revision, "rev_123");
        let entries = |title: &str| {
            &brief
                .sections
                .iter()
                .find(|s| s.title == title)
                .unwrap()
                .entries
        };
        let priorities = entries("Priorities & blocks");
        assert!(priorities[0].text.contains("blocked"));
        assert!(
            priorities[0]
                .detail
                .as_deref()
                .unwrap()
                .contains("msg_build")
        );
        assert!(priorities[1].text.contains("review"));
        assert_eq!(priorities[1].session_id.as_deref(), Some("ses_build"));
        let verified = entries("Verified results");
        assert_eq!(verified.len(), 1);
        assert!(
            verified[0]
                .detail
                .as_deref()
                .unwrap()
                .contains("Build passed")
        );
        let worker = &entries("Responsibilities")[0];
        assert!(worker.text.contains("uncertain") && worker.text.contains("pending"));
        assert!(worker.detail.as_deref().unwrap().contains("ses_supervisor"));
        let decision = &entries("Recorded decisions")[0];
        assert!(decision.text.contains("Markdown"));
        assert!(decision.detail.as_deref().unwrap().contains("docs"));
    }

    #[test]
    fn a_due_time_reads_as_a_utc_date_and_time_not_epoch_milliseconds() {
        for (due, expected) in [
            (1_797_537_605_000_u64, "Due 2026-12-17 20:00 UTC"),
            (951_829_620_000, "Due 2000-02-29 13:07 UTC"),
        ] {
            let mut snapshot = data();
            snapshot["outcomes"][0]["state"] = json!("scheduled");
            snapshot["outcomes"][0]["nextDueAt"] = json!(due);
            let brief = Brief::parse(&snapshot, "cgrp_demo", "ses_master", 4, false).unwrap();
            let detail = brief
                .sections
                .iter()
                .find(|section| section.title == "Responsibilities")
                .and_then(|section| section.entries.first())
                .and_then(|entry| entry.detail.clone())
                .unwrap();
            assert!(detail.contains(expected), "{detail}");
            assert!(!detail.contains("Unix ms"), "{detail}");
        }
    }

    #[test]
    fn a_different_scope_or_non_snapshot_is_not_a_new_brief() {
        for (field, value) in [
            ("groupID", json!("cgrp_other")),
            ("masterSessionID", json!("ses_other")),
            ("groupRevision", json!(3)),
            ("active", json!(true)),
            ("changed", json!(false)),
            ("outcomes", Value::Null),
            ("workers", Value::Null),
            ("decisions", Value::Null),
        ] {
            let mut snapshot = data();
            snapshot[field] = value;
            assert!(
                Brief::parse(&snapshot, "cgrp_demo", "ses_master", 4, false).is_err(),
                "{field}"
            );
        }
    }
}
