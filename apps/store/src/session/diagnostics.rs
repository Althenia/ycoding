use super::{
    Message,
    codec::{check, integer, key, table, text},
};
use crate::{Error, IndexOrder, KeyPart, Snapshot, TableDeclaration, TableSpec, Write, tuple_key};
use std::{collections::BTreeMap, ops::Bound};
use ycoding_schema::{
    JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder, mcp_skill,
    session_message::{AssistantContent, Compaction, Info, ToolState},
    skill,
};

pub const TABLES: &[TableDeclaration] = &[
    TableDeclaration::of::<HistoryTable>(),
    TableDeclaration::of::<TotalsTable>(),
    TableDeclaration::of::<SkillTable>(),
];

table!(HistoryTable, History, "session_diagnostic_history", {
    owner: LosslessString, seq: i64, saved: Option<i64>, entry: JsonValue
}, r, r.order_key(), &[], index, {
    let _ = (index, r);
    Err(Error::UnregisteredIndex)
}, Ok::<_, Error>(()), tx, { let _ = tx; });

table!(TotalsTable, Totals, "session_diagnostic_totals", {
    owner: LosslessString, count: i64, completed: i64, saved: i64
}, r, key(&r.owner), &[], index, {
    let _ = (index, r);
    Err(Error::UnregisteredIndex)
}, check(r.count > 0 && (0..=r.count).contains(&r.completed), "session_diagnostic_totals_check"), tx, { let _ = tx; });

table!(SkillTable, Skill, "session_diagnostic_skill", {
    owner: LosslessString, kind: i64, skill: Option<LosslessString>, boundary: i64,
    seq: i64, holder: LosslessString, ordinal: i64, reason: Option<LosslessString>, revision: Option<i64>
}, r, tuple_key(&[KeyPart::String(&r.owner), KeyPart::I64(r.kind), text(&r.skill), KeyPart::I64(r.boundary), KeyPart::I64(r.seq)]), &[], index, {
    let _ = (index, r);
    Err(Error::UnregisteredIndex)
}, Ok::<_, Error>(()), tx, { let _ = tx; });

fn field<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    object.get(&name.into())
}

impl History {
    fn order_key(&self) -> Vec<u8> {
        let created = match field(&self.entry, "created") {
            Some(JsonValue::Number(created)) => Some(*created as i64),
            _ => None,
        };
        let id = match field(&self.entry, "jobID") {
            Some(JsonValue::String(id)) => id.as_str().unwrap_or_default(),
            _ => "",
        };
        tuple_key(&[
            KeyPart::String(&self.owner),
            integer(created),
            KeyPart::Bytes(id.as_bytes()),
            KeyPart::I64(!self.seq),
        ])
    }

    /// The listed compaction whose message has this sequence.
    pub fn at(
        snapshot: &Snapshot,
        owner: &LosslessString,
        seq: i64,
    ) -> Result<Option<Self>, Error> {
        let at = Bound::Included(seq);
        let message =
            super::messages(snapshot, owner, at, at, IndexOrder::Ascending, None, 1)?.pop();
        let Some(job) = message.and_then(|message| Self::project(&message.record)) else {
            return Ok(None);
        };
        snapshot.get::<HistoryTable>(&HistoryTable::primary_key(&job))
    }

    pub(crate) fn project(row: &Message) -> Option<Self> {
        if row.type_.as_str() != Some("compaction") {
            return None;
        }
        let Some(JsonValue::String(id)) = field(&row.data, "jobID") else {
            return None;
        };
        let status = field(&row.data, "status");
        let completed =
            matches!(status, Some(JsonValue::String(value)) if value.as_str() == Some("completed"));
        let failed =
            matches!(status, Some(JsonValue::String(value)) if value.as_str() == Some("failed"));
        let metrics = field(&row.data, "metrics").unwrap_or(&JsonValue::Null);
        let saved = completed.then(|| {
            match (
                field(metrics, "inputTokens"),
                field(metrics, "retainedTokens"),
            ) {
                (Some(JsonValue::Number(input)), Some(JsonValue::Number(retained))) => {
                    (input - retained) as i64
                }
                _ => 0,
            }
        });
        let created = field(&row.data, "time").and_then(|time| field(time, "created"));
        let entry = ObjectEncoder::new()
            .field("jobID", id)
            .field(
                "trigger",
                field(&row.data, "trigger").unwrap_or(&JsonValue::Null),
            )
            .field("status", status.unwrap_or(&JsonValue::Null))
            .field("created", created.unwrap_or(&JsonValue::Null))
            .optional(
                "metrics",
                &completed.then(|| {
                    let mut fields = ObjectEncoder::new();
                    for name in [
                        "excludedMessages",
                        "excludedParts",
                        "inputTokens",
                        "retainedTokens",
                    ] {
                        fields =
                            fields.field(name, field(metrics, name).unwrap_or(&JsonValue::Null));
                    }
                    fields.finish()
                }),
            )
            .optional(
                "code",
                &failed.then(|| field(&row.data, "code").cloned().unwrap_or(JsonValue::Null)),
            )
            .finish();
        Some(Self {
            owner: row.session_id.clone(),
            seq: row.seq,
            saved,
            entry,
        })
    }
}

impl Totals {
    pub(crate) fn empty(owner: &LosslessString) -> Self {
        Self {
            owner: owner.clone(),
            count: 0,
            completed: 0,
            saved: 0,
        }
    }

    pub(crate) fn adjust(&mut self, job: &History, sign: i64) -> Result<(), Error> {
        self.count += sign;
        if let Some(saved) = job.saved {
            self.completed += sign;
            self.saved = if sign > 0 {
                self.saved.checked_add(saved)
            } else {
                self.saved.checked_sub(saved)
            }
            .ok_or(Error::Incompatible("compaction savings overflow"))?;
        }
        Ok(())
    }
}

impl Skill {
    pub const ACTIVATION: i64 = 0;
    pub const DEACTIVATION: i64 = 1;
    pub const SWITCH: i64 = 2;
    pub const COMPACTION: i64 = 3;
    pub const INVALID: i64 = 4;

    pub(crate) fn project(row: &Message) -> Vec<Self> {
        if !row.changes_skill_status() {
            return Vec::new();
        }
        let base = Self {
            owner: row.session_id.clone(),
            kind: Self::ACTIVATION,
            skill: None,
            boundary: row.seq,
            seq: row.seq,
            holder: row.id.clone(),
            ordinal: 0,
            reason: None,
            revision: None,
        };
        let Ok(info) = row.info() else {
            return vec![Self {
                kind: Self::INVALID,
                ..base
            }];
        };
        let mut facts = BTreeMap::new();
        let deactivations = match info {
            Info::Skill(skill) => {
                facts.insert(
                    (Self::ACTIVATION, skill.skill.clone()),
                    Self {
                        skill: Some(skill.skill),
                        ..base.clone()
                    },
                );
                skill.skill_deactivations
            }
            Info::Assistant(assistant) => {
                for (ordinal, activation) in assistant
                    .content
                    .iter()
                    .flat_map(tool_activations)
                    .filter(|a| !a.already_active)
                    .enumerate()
                {
                    facts
                        .entry((Self::ACTIVATION, activation.id.clone()))
                        .or_insert_with(|| Self {
                            skill: Some(activation.id),
                            ordinal: ordinal as i64,
                            ..base.clone()
                        });
                }
                assistant.skill_deactivations
            }
            Info::AgentSelected(_) => {
                return vec![Self {
                    kind: Self::SWITCH,
                    ..base
                }];
            }
            Info::Compaction(Compaction::Completed(completed)) => {
                return vec![Self {
                    kind: Self::COMPACTION,
                    boundary: completed.boundary.seq.get(),
                    revision: Some(completed.revision.get()),
                    ..base
                }];
            }
            Info::Compaction(Compaction::CompletedV1(_)) => {
                return vec![Self {
                    kind: Self::COMPACTION,
                    ..base
                }];
            }
            _ => return Vec::new(),
        };
        for change in deactivations.into_iter().flatten() {
            facts.insert(
                (Self::DEACTIVATION, change.skill.clone()),
                Self {
                    kind: Self::DEACTIVATION,
                    skill: Some(change.skill),
                    reason: Some(change.reason),
                    ..base.clone()
                },
            );
        }
        facts.into_values().collect()
    }
}

pub(super) fn changed(
    tx: &mut Write<'_>,
    old: Option<&Message>,
    new: Option<&Message>,
) -> Result<(), Error> {
    let before = old.and_then(History::project);
    let after = new.and_then(History::project);
    if before != after {
        for (job, sign) in before
            .iter()
            .map(|job| (job, -1))
            .chain(after.iter().map(|job| (job, 1)))
        {
            let key = key(&job.owner);
            let mut totals = tx
                .get::<TotalsTable>(&key)?
                .unwrap_or_else(|| Totals::empty(&job.owner));
            if sign < 0 {
                if !tx.delete::<HistoryTable>(&HistoryTable::primary_key(job))? {
                    return Err(Error::Incompatible("missing compaction history"));
                }
            } else {
                HistoryTable::insert(tx, job)?;
            }
            totals.adjust(job, sign)?;
            if totals.count == 0 {
                tx.delete::<TotalsTable>(&key)?;
            } else {
                TotalsTable::put(tx, &totals)?;
            }
        }
    }
    let before = old.map(Skill::project).unwrap_or_default();
    let after = new.map(Skill::project).unwrap_or_default();
    if before != after {
        for row in &before {
            tx.delete::<SkillTable>(&SkillTable::primary_key(row))?;
        }
        for row in &after {
            SkillTable::put(tx, row)?;
        }
    }
    if (!before.is_empty() || !after.is_empty()) && tx.registered::<super::prepared::WinnerTable>()
    {
        super::prepared::changed(tx, &before, &after, new)?;
    }
    Ok(())
}

const SKILL_TOOL: &str = "skill";

pub struct ToolActivation {
    pub id: skill::Id,
    pub name: skill::Name,
    pub directory: LosslessString,
    pub output: LosslessString,
    pub already_active: bool,
    pub conflicts: Option<skill::Conflicts>,
    pub entry: Option<mcp_skill::Entry>,
}

pub fn tool_activations(content: &AssistantContent) -> Vec<ToolActivation> {
    let AssistantContent::Tool(tool) = content else {
        return Vec::new();
    };
    if tool.name.as_str() == Some(SKILL_TOOL) {
        let ToolState::Completed(state) = &tool.state else {
            return Vec::new();
        };
        return activation_from(
            &JsonValue::Object(state.input.clone()),
            &JsonValue::Object(state.structured.clone()),
        )
        .into_iter()
        .collect();
    }
    if tool.name.as_str() != Some("execute") {
        return Vec::new();
    }
    let structured = match &tool.state {
        ToolState::Running(state) => &state.structured,
        ToolState::Completed(state) => &state.structured,
        ToolState::Error(state) => &state.structured,
        ToolState::Streaming(_) => return Vec::new(),
    };
    let Some(JsonValue::Array(calls)) = structured.get(&"toolCalls".into()) else {
        return Vec::new();
    };
    calls.iter().filter_map(nested_activation).collect()
}

fn nested_activation(call: &JsonValue) -> Option<ToolActivation> {
    let JsonValue::Object(call) = call else {
        return None;
    };
    let string = |key: &str| match call.get(&key.into()) {
        Some(JsonValue::String(value)) => value.as_str(),
        _ => None,
    };
    if string("id").is_none()
        || string("name") != Some(SKILL_TOOL)
        || string("status") != Some("completed")
    {
        return None;
    }
    activation_from(call.get(&"input".into())?, call.get(&"structured".into())?)
}

fn activation_from(input: &JsonValue, output: &JsonValue) -> Option<ToolActivation> {
    let path = JsonPath::default();
    let input = ObjectDecoder::new(input, &path).ok()?;
    let output = ObjectDecoder::new(output, &path).ok()?;
    let entry: Option<mcp_skill::Entry> = output.optional("entry").ok()?;
    let id = match input.optional("id").ok()? {
        Some(id) => id,
        None => {
            let origin = entry.as_ref()?;
            if input.field::<LosslessString>("server").ok()? != origin.server
                || input.field::<LosslessString>("uri").ok()? != origin.uri
            {
                return None;
            }
            output.field("skillID").ok()?
        }
    };
    Some(ToolActivation {
        id,
        name: output.field("name").ok()?,
        directory: output.field("directory").ok()?,
        output: output.field("output").ok()?,
        already_active: output.optional("alreadyActive").ok()?.unwrap_or(false),
        conflicts: output.optional("conflicts").ok()?,
        entry,
    })
}
