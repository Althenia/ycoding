use std::collections::BTreeSet;
use ycoding_schema::{
    DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder, instruction, mcp_skill,
    session_message::{self, AssistantContent, Compaction, ToolState},
    session_skill_status::{Conflict, Info, State},
    skill,
};

const SKILL_TOOL: &str = "skill";

#[derive(Clone, Debug, PartialEq)]
pub struct McpActivation {
    pub status: Info,
    pub entry: mcp_skill::Entry,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalActivation {
    pub status: Info,
    pub directory: LosslessString,
}

struct ToolActivation {
    id: skill::Id,
    name: skill::Name,
    directory: LosslessString,
    output: LosslessString,
    already_active: bool,
    conflicts: Option<skill::Conflicts>,
    entry: Option<mcp_skill::Entry>,
}

pub fn list(
    messages: &[session_message::Info],
    instruction_keys: &[instruction::Key],
) -> Vec<Info> {
    let mut statuses = Vec::<Info>::new();
    for message in messages {
        fold(&mut statuses, message, |_| true);
    }
    finish(statuses, instruction_keys)
}

pub(in crate::session) fn delivered_tools(
    messages: &[session_message::Info],
    results: &BTreeSet<&LosslessString>,
) -> impl Iterator<Item = skill::Id> {
    let mut statuses = Vec::new();
    for message in messages {
        fold(&mut statuses, message, |tool| {
            matches!(tool.state, ToolState::Completed(_) | ToolState::Error(_))
                && results.contains(&tool.id)
        });
    }
    statuses.into_iter().filter_map(|status| {
        (status.state == State::Active && status.activated_by.as_str() == Some("tool"))
            .then_some(status.id)
    })
}

pub(super) trait Changes {
    fn upsert(&mut self, status: Info);
    fn deactivate(&mut self, changes: Option<&[session_message::SkillDeactivation]>);
    fn deactivate_all(&mut self, reason: &'static str);
}

pub(super) fn fold(
    statuses: &mut impl Changes,
    message: &session_message::Info,
    available_tool: impl Fn(&session_message::AssistantTool) -> bool,
) {
    match message {
        session_message::Info::Skill(skill) => {
            statuses.upsert(Info {
                id: skill.skill.clone(),
                name: skill.name.clone(),
                activated_by: "reference".into(),
                activation_message_id: skill.id.clone(),
                content: skill.text.clone(),
                conflicts: Vec::new(),
                declarations: skill.conflicts.clone().unwrap_or_else(no_declarations),
                state: State::Active,
            });
            statuses.deactivate(skill.skill_deactivations.as_deref());
        }
        session_message::Info::Assistant(assistant) => {
            for activation in assistant
                .content
                .iter()
                .filter(|part| matches!(part, AssistantContent::Tool(tool) if available_tool(tool)))
                .flat_map(tool_activations)
            {
                if activation.already_active {
                    continue;
                }
                statuses.upsert(Info {
                    id: activation.id,
                    name: activation.name,
                    activated_by: "tool".into(),
                    activation_message_id: assistant.id.clone(),
                    content: activation.output,
                    conflicts: Vec::new(),
                    declarations: activation.conflicts.unwrap_or_else(no_declarations),
                    state: State::Active,
                });
            }
            statuses.deactivate(assistant.skill_deactivations.as_deref());
        }
        session_message::Info::AgentSelected(_) => statuses.deactivate_all("agent_switched"),
        session_message::Info::Compaction(
            Compaction::Completed(_) | Compaction::CompletedV1(_),
        ) => statuses.deactivate_all("compacted"),
        _ => {}
    }
}

pub(super) fn finish(statuses: Vec<Info>, instruction_keys: &[instruction::Key]) -> Vec<Info> {
    let conflicts = statuses
        .iter()
        .map(|status| conflicts_of(status, &statuses))
        .collect::<Vec<_>>();
    let statuses = statuses
        .into_iter()
        .zip(conflicts)
        .map(|(status, conflicts)| Info {
            conflicts,
            ..status
        })
        .collect();
    with_instructions(statuses, instruction_keys)
}

pub fn mcp_activation(messages: &[session_message::Info], id: &skill::Id) -> Option<McpActivation> {
    let status = list(messages, &[])
        .into_iter()
        .find(|candidate| &candidate.id == id && candidate.state == State::Active)
        .filter(|status| status.activated_by.as_str() == Some("tool"))?;
    let session_message::Info::Assistant(assistant) = messages.iter().find(|message| {
        matches!(message, session_message::Info::Assistant(assistant) if assistant.id == status.activation_message_id)
    })?
    else {
        return None;
    };
    assistant
        .content
        .iter()
        .flat_map(tool_activations)
        .rev()
        .find(|activation| {
            &activation.id == id && !activation.already_active && activation.entry.is_some()
        })
        .and_then(|activation| activation.entry)
        .map(|entry| McpActivation { status, entry })
}

pub fn local_activation(
    messages: &[session_message::Info],
    id: &skill::Id,
) -> Option<LocalActivation> {
    if id
        .as_str()
        .is_some_and(|value| crate::resources::mcp::skills::origin(value).is_some())
    {
        return None;
    }
    let status = list(messages, &[])
        .into_iter()
        .find(|candidate| &candidate.id == id && candidate.state == State::Active)?;
    let message = messages.iter().find(|message| match message {
        session_message::Info::Skill(skill) => skill.id == status.activation_message_id,
        session_message::Info::Assistant(assistant) => assistant.id == status.activation_message_id,
        _ => false,
    })?;
    match message {
        session_message::Info::Skill(skill) => local_directory(skill.directory.as_ref())
            .map(|directory| LocalActivation { status, directory }),
        session_message::Info::Assistant(assistant) => assistant
            .content
            .iter()
            .flat_map(tool_activations)
            .rev()
            .find(|activation| &activation.id == id && !activation.already_active)
            .and_then(|activation| local_directory(Some(&activation.directory)))
            .map(|directory| LocalActivation { status, directory }),
        _ => None,
    }
}

fn local_directory(directory: Option<&LosslessString>) -> Option<LosslessString> {
    let directory = directory?;
    let text = directory.as_str()?;
    (std::path::Path::new(text).is_absolute() && !text.contains('\0')).then(|| directory.clone())
}

fn no_declarations() -> skill::Conflicts {
    skill::Conflicts {
        skills: Vec::new(),
        instructions: Vec::new(),
    }
}

impl Changes for Vec<Info> {
    fn upsert(&mut self, status: Info) {
        match self.iter_mut().find(|existing| existing.id == status.id) {
            Some(existing) => *existing = status,
            None => self.push(status),
        }
    }

    fn deactivate(&mut self, deactivations: Option<&[session_message::SkillDeactivation]>) {
        for deactivation in deactivations.unwrap_or_default() {
            if let Some(status) = self
                .iter_mut()
                .find(|status| status.id == deactivation.skill)
            {
                status.state = State::Inactive {
                    inactive_reason: deactivation.reason.clone(),
                };
            }
        }
    }

    fn deactivate_all(&mut self, reason: &'static str) {
        for status in self {
            status.state = State::Inactive {
                inactive_reason: reason.into(),
            };
        }
    }
}

fn conflicts_of(status: &Info, statuses: &[Info]) -> Vec<Conflict> {
    if status.state != State::Active {
        return Vec::new();
    }
    let active = |id: &skill::Id| {
        statuses
            .iter()
            .find(|candidate| &candidate.id == id && candidate.state == State::Active)
    };
    let mut related = status.declarations.skills.clone();
    for source in statuses
        .iter()
        .filter(|candidate| candidate.state == State::Active)
        .filter(|candidate| candidate.declarations.skills.contains(&status.id))
    {
        related.push(source.id.clone());
    }
    let mut seen = Vec::<&skill::Id>::new();
    related
        .iter()
        .filter(|id| {
            if seen.contains(id) {
                return false;
            }
            seen.push(id);
            true
        })
        .filter(|id| **id != status.id)
        .filter_map(|id| {
            active(id).map(|target| Conflict {
                r#type: "skill".into(),
                id: id.clone(),
                name: target.name.clone(),
            })
        })
        .collect()
}

pub(super) fn with_instructions(
    mut statuses: Vec<Info>,
    instruction_keys: &[instruction::Key],
) -> Vec<Info> {
    if instruction_keys.is_empty() {
        return statuses;
    }
    for status in statuses
        .iter_mut()
        .filter(|status| status.state == State::Active)
    {
        status.conflicts.extend(
            status
                .declarations
                .instructions
                .iter()
                .filter(|key| instruction_keys.contains(key))
                .filter_map(|key| match key.encode() {
                    JsonValue::String(text) => Some(Conflict {
                        r#type: "instruction".into(),
                        id: text.clone(),
                        name: text,
                    }),
                    _ => None,
                }),
        );
    }
    statuses
}

fn tool_activations(content: &AssistantContent) -> Vec<ToolActivation> {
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
    Some(ToolActivation {
        id: input.field("id").ok()?,
        name: output.field("name").ok()?,
        directory: output.field("directory").ok()?,
        output: output.field("output").ok()?,
        already_active: output.optional("alreadyActive").ok()?.unwrap_or(false),
        conflicts: output.optional("conflicts").ok()?,
        entry: output.optional("entry").ok()?,
    })
}
