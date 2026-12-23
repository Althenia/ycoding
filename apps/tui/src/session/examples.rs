//! Example Sessions that put the real composer and delivery receipts into one state each.
//! Nothing here reaches the runtime.
use super::*;

pub(crate) const STATES: [&str; 5] = ["Empty", "Attached", "Steer", "Failed", "Sent"];

const DRAFT: &str = "Also check the tests";

pub(crate) fn composer(state: usize) -> App {
    let mut app = App::new(
        Location {
            directory: "example".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_example".into()),
    );
    app.online = true;
    app.fresh = true;
    match STATES[state.min(STATES.len() - 1)] {
        "Attached" => {
            app.draft.insert(DRAFT);
            app.draft.attach(vec![crate::clipboard::File {
                name: "notes.txt".into(),
                mime: "text/plain",
                bytes: b"example".to_vec(),
            }]);
        }
        "Steer" => app.transcript.pending.push(json!({
            "id": "msg_example", "type": "user", "delivery": "steer",
            "data": {"text": DRAFT}
        })),
        "Failed" => {
            app.receipt = Some(Submission {
                id: "msg_example".into(),
                prompt: Prompt {
                    text: DRAFT.into(),
                    editor: Editor::default(),
                    delivery: Delivery::Steer,
                    command: None,
                    skill: None,
                    files: Arc::from([]),
                    mentions: Vec::new(),
                    uploaded: Vec::new(),
                    agents: Vec::new(),
                    skills: Vec::new(),
                    stage_files: false,
                    stage_text: false,
                    text_upload: None,
                    editor_done: false,
                },
                state: SendState::Rejected,
                epoch: String::new(),
                admitted: None,
            });
        }
        "Sent" => app.transcript.pending.push(json!({
            "id": "msg_example", "type": "user", "delivery": "queue",
            "data": {"text": DRAFT}
        })),
        _ => {}
    }
    app
}
