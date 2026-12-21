use crate::ui::{Page, State as DesktopState};

pub use crate::voice_audio::Selection;

pub use ycoding_client::voice_device::{
    DEFAULT_STOP_PHRASES, LiveControl, LiveVoice, LiveVoiceEvent, LiveVoiceSettings, Provider,
    SpeechInput, SpeechOutput, State,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Scope {
    pub revision: u64,
    pub session: String,
}

impl Scope {
    pub(crate) fn current(state: &DesktopState) -> Option<Self> {
        if state.page != Page::Chat || state.dot_thread.is_some() {
            return None;
        }
        let session = state.chat.selected_session.as_ref()?;
        let row = state.chat.session.as_ref()?;
        if row.id != *session
            || !row.ordinary
            || row.archived
            || row.parent_id.is_some()
            || state
                .chat
                .tool_session
                .as_ref()
                .is_some_and(|owner| owner.id != *session || owner.standalone)
        {
            return None;
        }
        let revision = state.connection.revision()?;
        let groups = crate::view::visible(&state.projects, Some(revision));
        if let Some(project) = &state.project_home.conversation
            && !groups?.iter().any(|group| {
                group.id == *project && group.active && group.master.session_id == *session
            })
        {
            return None;
        }
        if groups.is_some_and(|groups| {
            groups.iter().any(|group| {
                (!group.active && group.master.session_id == *session)
                    || group
                        .members
                        .iter()
                        .any(|member| member.session_id == *session)
            })
        }) {
            return None;
        }
        Some(Self {
            revision,
            session: session.clone(),
        })
    }
}

pub trait Conversation {
    fn mute(&self, muted: bool) -> Result<(), String>;
    fn interrupt(&self) -> Result<(), String>;
    fn stop(&self);
    fn events(&self) -> async_channel::Receiver<State>;
}

impl Conversation for ycoding_client::voice_device::Conversation {
    fn mute(&self, muted: bool) -> Result<(), String> {
        self.mute(muted)
    }

    fn interrupt(&self) -> Result<(), String> {
        self.interrupt()
    }

    fn stop(&self) {
        self.stop();
    }

    fn events(&self) -> async_channel::Receiver<State> {
        self.events()
    }
}

pub trait LiveConversation {
    fn say(&self, text: &str) -> Result<(), String>;
    fn mute(&self, muted: bool) -> Result<(), String>;
    fn stop(&self);
    fn events(&self) -> async_channel::Receiver<LiveVoiceEvent>;
}

impl LiveConversation for LiveVoice {
    fn say(&self, text: &str) -> Result<(), String> {
        self.say(text)
    }

    fn mute(&self, muted: bool) -> Result<(), String> {
        self.mute(muted)
    }

    fn stop(&self) {
        self.stop();
    }

    fn events(&self) -> async_channel::Receiver<LiveVoiceEvent> {
        self.events()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{AtRevision, Participant, ProjectGroup, Read};

    #[test]
    fn voice_follows_bound_roots_and_current_active_masters_only() {
        let mut state = crate::ui_state_tests::open_session(4, "ses_selected");
        state.chat.selected_session = Some("ses_selected".into());
        assert!(Scope::current(&state).is_some());
        state.chat.session.as_mut().unwrap().parent_id = Some("ses_parent".into());
        assert!(Scope::current(&state).is_none());
        state.chat.session.as_mut().unwrap().parent_id = None;
        let participant = |id: &str| Participant {
            session_id: id.into(),
            title: id.into(),
            directory: "/work".into(),
            state: "idle".into(),
        };
        let roster = |revision, active, master, members| {
            Read::Ready(AtRevision {
                revision,
                value: vec![ProjectGroup {
                    id: "project".into(),
                    name: "Project".into(),
                    outcome: None,
                    revision: 1,
                    active,
                    master,
                    members,
                }],
            })
        };
        state.projects = roster(
            4,
            true,
            participant("ses_other"),
            vec![participant("ses_selected")],
        );
        assert!(Scope::current(&state).is_none());
        state.project_home.conversation = Some("project".into());
        for (revision, active, available) in [(4, true, true), (4, false, false), (3, true, false)]
        {
            state.projects = roster(revision, active, participant("ses_selected"), vec![]);
            assert_eq!(Scope::current(&state).is_some(), available);
        }
    }
}
