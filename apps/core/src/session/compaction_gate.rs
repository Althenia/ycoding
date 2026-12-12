use super::{
    compaction_policy::{Advisory, Resolved},
    context_pressure::{Usage, estimated_input_tokens},
};
use ycoding_ai::{llm, openai_responses};
use ycoding_schema::session_message;

pub fn target_input_tokens(context_window_tokens: i64, policy: &Resolved) -> i64 {
    let consider = match policy.advisory {
        Advisory::Disabled => 70,
        Advisory::Thresholds {
            consider_percent, ..
        } => consider_percent,
    };
    context_window_tokens * consider / 100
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

pub fn reduced_provider_input_tokens(
    request: &llm::Request,
    full_history: &[session_message::Info],
    prefix_len: usize,
) -> Option<i64> {
    let (last_user, completed_after_user) = full_history.iter().fold(
        (None, false),
        |(last_user, completed), message| match message {
            session_message::Info::User(user) => (Some(user), false),
            session_message::Info::Assistant(assistant) if assistant.time.completed.is_some() => {
                (last_user, true)
            }
            _ => (last_user, completed),
        },
    );
    let prefix = &full_history[..prefix_len.min(full_history.len())];
    let removable = prefix
        .iter()
        .filter_map(|message| match message {
            session_message::Info::User(user)
                if last_user
                    .is_some_and(|last_user| user.id != last_user.id || completed_after_user)
                    && user.time.consumed.is_some() =>
            {
                Some(message_name(&user.id))
            }
            session_message::Info::Assistant(assistant) if assistant.time.completed.is_some() => {
                Some(message_name(&assistant.id))
            }
            session_message::Info::Shell(shell) if shell.time.completed.is_some() => {
                Some(message_name(&shell.id))
            }
            session_message::Info::Synthetic(synthetic) => Some(message_name(&synthetic.id)),
            session_message::Info::Skill(skill) => Some(message_name(&skill.id)),
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    if removable.is_empty() {
        return None;
    }
    let mut removed_assistant = false;
    let reduced = llm::Request {
        messages: request
            .messages
            .iter()
            .filter(|message| {
                if message.role == llm::Role::Tool && message.id.is_none() {
                    return message.volatile || !removed_assistant;
                }
                removed_assistant = message.role == llm::Role::Assistant
                    && !message.volatile
                    && message.id.as_ref().is_some_and(|id| {
                        removable.contains(id.to_utf8().unwrap_or_default().as_str())
                    });
                message.role == llm::Role::System
                    || message.volatile
                    || match &message.id {
                        None => true,
                        Some(id) => !removable.contains(id.to_utf8().unwrap_or_default().as_str()),
                    }
            })
            .cloned()
            .collect(),
        ..request.clone()
    };
    Some(estimated_provider_input_tokens(&reduced))
}

pub fn can_reduce(
    request: &llm::Request,
    history: &[session_message::Info],
    target_max_input_tokens: i64,
) -> bool {
    reduced_provider_input_tokens(request, history, history.len())
        .is_some_and(|tokens| tokens < target_max_input_tokens)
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

pub use crate::resources::decision::workflows::{
    RetentionAssessmentInput, RetentionAssessmentOutcome, RetentionCandidate,
    assess_retention_candidates,
};
