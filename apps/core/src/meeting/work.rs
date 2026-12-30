use crate::session::{analysis, info, key, store::Service};
use std::ops::Bound;
use ycoding_schema::{
    JsonValue, location, session,
    session_message::{self, AssistantContent, Info, ToolState},
};
use ycoding_store::{
    Error, IndexOrder,
    session::{self as tables, AdmissionReceiptTable, MessageTable, PendingTable, SessionTable},
};

pub struct Evidence {
    pub state: &'static str,
    pub diff: String,
    pub verification: String,
}

impl Evidence {
    fn append(target: &mut String, value: &str, separator: &str) {
        if value.is_empty() || target.len() >= 4096 {
            return;
        }
        if !target.is_empty() {
            target.push_str(separator);
        }
        target.extend(value.chars().take(1025));
        if target.encode_utf16().count() > 1024 {
            let mut used = 0;
            let end = target
                .char_indices()
                .find_map(|(at, ch)| {
                    used += ch.len_utf16();
                    (used > 1023).then_some(at)
                })
                .unwrap_or(target.len());
            target.truncate(end);
            target.push('…');
        }
    }

    fn step(&mut self, step: session_message::Assistant) {
        self.state = match step.error {
            Some(error) if matches!(error.r#type.as_str(), Some("aborted" | "interrupted")) => {
                "interrupted"
            }
            Some(_) => "failed",
            None if step.time.completed.is_some()
                && step.finish.is_some_and(|finish| {
                    !matches!(finish.0.as_str(), Some("tool_calls" | "tool-calls"))
                }) =>
            {
                "completed"
            }
            None => "interrupted",
        };
        for part in step.content {
            let AssistantContent::Tool(tool) = part else {
                continue;
            };
            let ToolState::Completed(done) = tool.state else {
                continue;
            };
            match tool.name.as_str() {
                Some("shell") => {
                    if let Some(JsonValue::Number(exit)) = done.structured.get(&"exit".into())
                        && exit.is_finite()
                        && exit.fract() == 0.0
                    {
                        Self::append(&mut self.verification, &format!("Shell exit {exit}"), " · ");
                    }
                }
                Some("edit" | "patch" | "apply_patch" | "write") => {
                    let Some(JsonValue::Array(files)) = done.structured.get(&"files".into()) else {
                        continue;
                    };
                    for file in files {
                        let JsonValue::Object(data) = file else {
                            continue;
                        };
                        let Some(JsonValue::String(file)) = data.get(&"file".into()) else {
                            continue;
                        };
                        let Some(path) = file.as_str() else { continue };
                        if path.is_empty()
                            || std::path::Path::new(path).components().any(|part| {
                                !matches!(
                                    part,
                                    std::path::Component::Normal(_) | std::path::Component::CurDir
                                )
                            })
                        {
                            continue;
                        }
                        let patch = match data.get(&"patch".into()) {
                            Some(JsonValue::String(patch)) => {
                                patch.as_str().filter(|p| !p.is_empty())
                            }
                            _ => None,
                        };
                        Self::append(&mut self.diff, patch.unwrap_or(path), "\n");
                    }
                }
                _ => {}
            }
        }
    }
}

pub fn read(
    store: &Service,
    location: &location::Ref,
    sid: &session::Id,
    input: Option<&session_message::Id>,
    active: bool,
) -> Result<Option<Evidence>, Error> {
    let snapshot = store.client.snapshot()?;
    let Some(owner) = snapshot.get::<SessionTable>(&key(sid.as_lossless()))? else {
        return Ok(None);
    };
    if owner.time_removed.is_some()
        || owner.parent_id.is_some()
        || owner.revert.is_some()
        || owner.agent.as_ref().and_then(|v| v.as_str()) == Some(analysis::AGENT)
        || info::from_row(&owner)?.location != *location
    {
        return Ok(None);
    }
    let mut evidence = Evidence {
        state: "draft",
        diff: String::new(),
        verification: String::new(),
    };
    let Some(input) = input else {
        evidence.state = "previous";
        return Ok(Some(evidence));
    };
    let input_key = key(input.as_lossless());
    let Some(prompt) = snapshot.get::<MessageTable>(&input_key)? else {
        if let Some(pending) = snapshot.get::<PendingTable>(&input_key)? {
            if pending.session_id != owner.id {
                return Ok(None);
            }
            evidence.state = "pending";
        } else if snapshot.get::<AdmissionReceiptTable>(&input_key)?.is_some() {
            evidence.state = "unavailable";
        }
        return Ok(Some(evidence));
    };
    if prompt.session_id != owner.id || prompt.type_.as_str() != Some("user") {
        return Ok(None);
    }
    evidence.state = "interrupted";
    let rows = tables::message_cursors(
        &snapshot,
        &owner.id,
        Bound::Excluded(prompt.seq),
        Bound::Unbounded,
        IndexOrder::Ascending,
        None,
        129,
    )?;
    for (index, cursor) in rows.into_iter().enumerate() {
        let Some(row) = snapshot.get::<MessageTable>(&cursor.primary_key)? else {
            return Ok(None);
        };
        if matches!(row.type_.as_str(), Some("user" | "shell")) {
            return Ok(Some(evidence));
        }
        if index == 128 {
            evidence.state = "unavailable";
            return Ok(Some(evidence));
        }
        if row.type_.as_str() == Some("assistant")
            && let Info::Assistant(step) = row.into_info()?
        {
            evidence.step(*step);
        }
    }
    if active {
        evidence.state = "running";
    }
    Ok(Some(evidence))
}
