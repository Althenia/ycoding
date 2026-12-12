use crate::session::prompt_cache::sha256;
use ycoding_schema::{
    DomainEncode, event, session, session_message, session_orchestration::NotificationType,
    tool_invocation,
};

pub struct Launch {
    pub child_id: session::Id,
    pub input_id: session_message::Id,
    pub launch_event_id: event::Id,
    pub started_event_id: event::Id,
    digest: String,
}

impl Launch {
    pub fn new(
        parent_id: &session::Id,
        source: &tool_invocation::Source,
        invocation_id: &ycoding_schema::LosslessString,
    ) -> Self {
        let digest = match source {
            tool_invocation::Source::Assistant(source) => sha256(&format!(
                "{}\0{}\0{}",
                text(parent_id.as_lossless()),
                text(source.message_id.as_lossless()),
                text(&source.call_id),
            )),
            tool_invocation::Source::External(_) => sha256(&format!(
                "external\0{}\0{}\0{}",
                text(parent_id.as_lossless()),
                ycoding_schema::stringify_json(&source.encode()),
                text(invocation_id),
            )),
        };
        let short = &digest[..24];
        Self {
            child_id: session::Id::new(format!("ses_task_{short}")).expect("hex identifier"),
            input_id: session_message::Id::new(format!("msg_task_{short}"))
                .expect("hex identifier"),
            launch_event_id: event::Id::new(format!("evt_task_{short}")).expect("hex identifier"),
            started_event_id: event::Id::new(format!("evt_task_started_{short}"))
                .expect("hex identifier"),
            digest,
        }
    }

    pub fn answer(&self, question_id: &str) -> session_message::Id {
        let hash = sha256(&format!("{}\0{question_id}", self.digest));
        session_message::Id::new(format!("msg_task_answer_{}", &hash[..24]))
            .expect("hex identifier")
    }

    pub fn notification(&self, revision: i64, kind: &NotificationType) -> session_message::Id {
        let hash = sha256(&format!(
            "{}\0{revision}\0{}",
            self.digest,
            notification_name(kind)
        ));
        session_message::Id::new(format!("msg_task_notice_{}", &hash[..24]))
            .expect("hex identifier")
    }
}

pub fn send(parent_id: &str, message_id: &str, call_id: &str) -> session_message::Id {
    let hash = sha256(&format!("{parent_id}\0{message_id}\0{call_id}"));
    session_message::Id::new(format!("msg_task_send_{}", &hash[..24])).expect("hex identifier")
}

pub(super) fn notification_name(kind: &NotificationType) -> &'static str {
    match kind {
        NotificationType::Question => "question",
        NotificationType::Completed => "completed",
        NotificationType::Failed => "failed",
        NotificationType::Cancelled => "cancelled",
        NotificationType::Lost => "lost",
        NotificationType::Resumed => "resumed",
        NotificationType::Progress => "progress",
        NotificationType::Handback => "handback",
    }
}

fn text(value: &ycoding_schema::LosslessString) -> &str {
    value.as_str().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::tool_invocation::{AssistantSource, ExternalSource, Source};

    #[test]
    fn assistant_launch_keeps_the_historical_child_identity() {
        let parent = session::Id::new("ses_parent").unwrap();
        let message = session_message::Id::new("msg_assistant").unwrap();
        let call: ycoding_schema::LosslessString = "call_one".into();
        let expected = sha256("ses_parent\0msg_assistant\0call_one");
        let launch = Launch::new(
            &parent,
            &Source::Assistant(AssistantSource {
                message_id: message,
                call_id: call.clone(),
            }),
            &call,
        );
        let expected_id = format!("ses_task_{}", &expected[..24]);
        assert_eq!(
            launch.child_id.as_lossless().as_str(),
            Some(expected_id.as_str())
        );
    }

    #[test]
    fn nested_external_launches_have_distinct_child_identities() {
        let parent = session::Id::new("ses_parent").unwrap();
        let source = Source::External(ExternalSource {
            invocation_id: "request_one".into(),
        });
        let first = Launch::new(&parent, &source, &"nested_one".into());
        let second = Launch::new(&parent, &source, &"nested_two".into());
        assert_ne!(first.child_id, second.child_id);
    }
}
