use std::path::Path;

use serde_json::{Value, json};

use crate::ui::{self, Draft, DraftTarget, Page, State};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Owner {
    pub revision: u64,
    pub session: Option<String>,
    pub directory: String,
    pub workspace: Option<String>,
}

impl Owner {
    pub fn current(state: &State, directory: Option<&str>) -> Option<Self> {
        if state.page != Page::Chat {
            return None;
        }
        let revision = state.connection.revision()?;
        if let Some(session) = &state.chat.tool_session {
            return (!session.standalone
                && state.chat.selected_session.as_ref() == Some(&session.id)
                && Path::new(&session.directory).is_absolute())
            .then(|| Self {
                revision,
                session: Some(session.id.clone()),
                directory: session.directory.clone(),
                workspace: session.workspace_id.clone(),
            });
        }
        let directory = directory?;
        if state.chat.selected_session.is_some()
            || !crate::view::visible(&state.chat.directories, Some(revision))?
                .iter()
                .any(|entry| entry.path == directory)
            || !Path::new(directory).is_absolute()
        {
            return None;
        }
        Some(Self {
            revision,
            session: None,
            directory: directory.into(),
            workspace: None,
        })
    }

    pub(crate) fn matches(&self, state: &State) -> bool {
        Self::current(state, Some(&self.directory)).as_ref() == Some(self)
    }

    pub(crate) fn owns(&self, draft: &Draft) -> bool {
        self.revision == draft.revision
            && match &draft.target {
                DraftTarget::Existing => self.session.as_deref() == Some(&draft.ids.session_id),
                DraftTarget::New { directory, .. } => {
                    self.session.is_none() && directory.as_deref() == Some(&self.directory)
                }
            }
    }
}

#[derive(Clone, Eq, PartialEq)]
struct Selection(Value);

impl std::fmt::Debug for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EditorSelection")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Key {
    generation: u64,
    sequence: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub owner: Owner,
    pub generation: u64,
    pub status: &'static str,
    sequence: u64,
    selection: Option<Selection>,
    excluded: Option<Selection>,
    sent: Option<Selection>,
}

impl Report {
    pub(crate) fn new(owner: Owner, generation: u64) -> Self {
        Self {
            owner,
            generation,
            status: "Connecting to IDE…",
            sequence: 0,
            selection: None,
            excluded: None,
            sent: None,
        }
    }

    pub(crate) fn update(&mut self, status: &'static str, selection: Option<Value>) {
        self.status = status;
        let selection = selection.and_then(|value| {
            ycoding_client::editor::context(&value)?;
            Some(Selection(
                json!({"filePath":value["filePath"],"ranges":value["ranges"]}),
            ))
        });
        if self.selection != selection {
            self.sequence = self.sequence.wrapping_add(1);
            self.selection = selection;
        }
    }

    pub fn file(&self) -> Option<&str> {
        self.selection.as_ref()?.0["filePath"].as_str()
    }

    pub fn excluded(&self) -> bool {
        self.selection.is_some() && self.selection == self.excluded
    }

    pub fn sent(&self) -> bool {
        self.selection.is_some() && self.selection == self.sent
    }

    pub(crate) fn toggle(&mut self) {
        self.excluded = if self.excluded() {
            None
        } else {
            self.selection.clone()
        };
    }

    pub(crate) fn key(&self, draft: &ui::Draft) -> Option<Key> {
        (self.selection.is_some()
            && !self.excluded()
            && !self.sent()
            && self.owner.owns(draft)
            && crate::slash::desktop_slash_command(&draft.text, &[]).is_none())
        .then_some(Key {
            generation: self.generation,
            sequence: self.sequence,
        })
    }

    pub(crate) fn capture(&self, draft: &ui::Draft) -> Option<Admission> {
        if self.key(draft) != draft.editor || draft.editor.is_none() {
            return None;
        }
        let selection = self.selection.clone()?;
        let text = ycoding_client::editor::context(&selection.0)?;
        let id = crate::application::new_id("msg_").ok()?;
        Some(Admission {
            owner: self.owner.clone(),
            generation: self.generation,
            selection,
            id,
            text,
            attempted: false,
            confirmed: false,
        })
    }

    pub(crate) fn confirm(&mut self, admission: &Admission) {
        if self.owner == admission.owner
            && self.generation == admission.generation
            && admission.confirmed
        {
            self.sent = Some(admission.selection.clone());
        }
    }
}

pub(crate) struct Admission {
    pub owner: Owner,
    generation: u64,
    selection: Selection,
    pub id: String,
    pub text: String,
    pub attempted: bool,
    pub confirmed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displayed_selection_capture_is_exact_and_sent_selection_is_not_repeated() {
        let owner = Owner {
            revision: 9,
            session: Some("ses_fixture".into()),
            directory: "/repo".into(),
            workspace: None,
        };
        let mut report = Report::new(owner.clone(), 2);
        let selection = |text| {
            json!({"filePath":"/repo/example.rs","ranges":[
                {"text":text,"selection":{"start":{"line":1,"character":1},"end":{"line":1,"character":5}}}
            ]})
        };
        let mut draft = ui::Draft {
            revision: 9,
            attempt: 1,
            ids: ui::DraftIds {
                session_id: "ses_fixture".into(),
                message_id: "msg_fixture".into(),
            },
            target: DraftTarget::Existing,
            text: "First prompt".into(),
            picks: Vec::new(),
            images: Default::default(),
            pastes: Default::default(),
            restored: None,
            revert: None,
            editor: None,
            answer_targets: Vec::new(),
        };
        report.update("IDE connected", Some(selection("old selection")));
        draft.editor = report.key(&draft);
        assert!(draft.editor.is_some());
        report.update("IDE connected", Some(selection("new selection")));
        assert!(report.capture(&draft).is_none());
        draft.editor = report.key(&draft);
        let mut admission = report
            .capture(&draft)
            .expect("exact captured IDE selection");
        assert!(admission.text.contains("new selection"));
        assert_eq!(admission.owner, owner);
        report.toggle();
        assert!(report.key(&draft).is_none());
        report.toggle();
        assert!(report.capture(&draft).is_some());
        admission.confirmed = true;
        report.confirm(&admission);
        assert!(report.sent());
        assert!(report.capture(&draft).is_none());
        report.update("IDE connected", Some(selection("another selection")));
        draft.ids.session_id = "ses_other".into();
        assert!(report.key(&draft).is_none());
    }
}
