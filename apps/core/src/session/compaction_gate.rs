use super::context_pressure::{COMPACTION_TARGET_PERCENT, Usage, estimated_input_tokens};
use ycoding_ai::{llm, openai_responses};
use ycoding_schema::session_message;

pub fn target_input_tokens(cap: i64) -> i64 {
    ((i128::from(cap) * i128::from(COMPACTION_TARGET_PERCENT) / 100) as i64).max(1)
}

pub fn estimated_provider_input_tokens(request: &llm::Request) -> i64 {
    if !request.model.route.id.contains("responses") {
        return estimated_input_tokens(Usage {
            system: &request.system,
            tools: &request.tools,
            messages: &request.messages,
        });
    }
    let resolved = request.resolved();
    let pruned = openai_responses::prune_messages(&resolved);
    estimated_input_tokens(Usage {
        system: &resolved.system,
        tools: &resolved.tools,
        messages: &pruned,
    })
}

/// What the gate needs to know of one history message.
#[derive(Clone, Debug)]
pub struct Outline {
    pub id: session_message::Id,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    User { consumed: bool },
    Assistant { completed: bool, working: bool },
    Shell { completed: bool },
    Synthetic,
    Skill,
    Compaction,
    Other,
}

impl From<&session_message::Info> for Outline {
    fn from(message: &session_message::Info) -> Self {
        Self {
            id: message.id().clone(),
            kind: match message {
                session_message::Info::User(user) => Kind::User {
                    consumed: user.time.consumed.is_some(),
                },
                session_message::Info::Assistant(assistant) => Kind::Assistant {
                    completed: assistant.time.completed.is_some(),
                    working: assistant.content.iter().any(|part| {
                        matches!(part, session_message::AssistantContent::Tool(tool)
                            if matches!(tool.state, session_message::ToolState::Streaming(_)
                                | session_message::ToolState::Running(_)))
                    }),
                },
                session_message::Info::Shell(shell) => Kind::Shell {
                    completed: shell.time.completed.is_some(),
                },
                session_message::Info::Synthetic(_) => Kind::Synthetic,
                session_message::Info::Skill(_) => Kind::Skill,
                session_message::Info::Compaction(_) => Kind::Compaction,
                _ => Kind::Other,
            },
        }
    }
}

/// The request without the first `prefix_len` history messages; only what stays is copied. The
/// caller ends the prefix before a prompt that still waits.
pub fn reduced_request(
    request: &llm::Request,
    full_history: &[Outline],
    prefix_len: usize,
) -> Option<llm::Request> {
    let (last_user, completed_after_user) = full_history.iter().fold(
        (None, false),
        |(last_user, completed), message| match message.kind {
            Kind::User { .. } => (Some(&message.id), false),
            Kind::Assistant {
                completed: true, ..
            } => (last_user, true),
            _ => (last_user, completed),
        },
    );
    let removable = full_history[..prefix_len.min(full_history.len())]
        .iter()
        .filter(|message| match message.kind {
            Kind::User { .. } => last_user != Some(&message.id) || completed_after_user,
            Kind::Assistant { completed, .. } | Kind::Shell { completed } => completed,
            Kind::Synthetic | Kind::Skill => true,
            Kind::Compaction | Kind::Other => false,
        })
        .map(|message| message_name(&message.id))
        .collect::<std::collections::HashSet<_>>();
    if removable.is_empty() {
        return None;
    }
    let mut removed_assistant = false;
    let mut stays = |message: &llm::Message| {
        if message.role == llm::Role::Tool && message.id.is_none() {
            return message.volatile || !removed_assistant;
        }
        let removed = message
            .id
            .as_ref()
            .is_some_and(|id| removable.contains(id.to_utf8().unwrap_or_default().as_str()));
        removed_assistant = message.role == llm::Role::Assistant && !message.volatile && removed;
        message.role == llm::Role::System || message.volatile || !removed
    };
    let messages = request
        .messages
        .iter()
        .filter(|message| stays(message))
        .cloned()
        .collect();
    Some(request.with_messages(messages))
}

pub fn can_reduce(
    request: &llm::Request,
    history: &[session_message::Info],
    target_max_input_tokens: i64,
) -> bool {
    let outline = history.iter().map(Outline::from).collect::<Vec<_>>();
    reduced_request(request, &outline, outline.len())
        .is_some_and(|reduced| estimated_provider_input_tokens(&reduced) < target_max_input_tokens)
}

pub fn scaled_remaining_tokens(estimate: i64, reduced_estimate: i64, pressure: i64) -> i64 {
    if pressure <= estimate || estimate <= 0 {
        return reduced_estimate;
    }
    ((reduced_estimate.max(0) as i128) * (pressure as i128) / (estimate as i128)) as i64
}

fn message_name(id: &session_message::Id) -> String {
    id.as_lossless().to_utf8().unwrap_or_default()
}
