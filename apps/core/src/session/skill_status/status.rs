use std::collections::{BTreeMap, BTreeSet};
use ycoding_schema::{
    DomainEncode, JsonValue, LosslessString, instruction, mcp_skill,
    session_message::{self, AssistantContent, Compaction, ToolState},
    session_skill_status::{Conflict, Info, State},
    skill,
};
use ycoding_store::session::diagnostics::tool_activations;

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
    let mut active = BTreeMap::new();
    let mut incoming = BTreeMap::<&skill::Id, Vec<&skill::Id>>::new();
    for status in statuses
        .iter()
        .filter(|status| status.state == State::Active)
    {
        active.insert(&status.id, &status.name);
        for id in &status.declarations.skills {
            incoming.entry(id).or_default().push(&status.id);
        }
    }
    let conflicts = statuses
        .iter()
        .map(|status| {
            if status.state != State::Active {
                return Vec::new();
            }
            let mut seen = BTreeSet::new();
            status
                .declarations
                .skills
                .iter()
                .chain(incoming.get(&status.id).into_iter().flatten().copied())
                .filter(|id| **id != status.id && seen.insert(*id))
                .filter_map(|id| {
                    active.get(id).map(|name| Conflict {
                        r#type: "skill".into(),
                        id: id.clone(),
                        name: (*name).clone(),
                    })
                })
                .collect()
        })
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
