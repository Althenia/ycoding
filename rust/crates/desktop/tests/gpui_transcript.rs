#![cfg(target_os = "macos")]

use gpui::{Context, TestAppContext, Window, point, prelude::*, px};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    ui::{self, Intent},
};

type Saved = (u64, String, String, String);
struct Transcript {
    state: ui::State,
    saved: Rc<RefCell<Vec<Saved>>>,
}
impl Render for Transcript {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let saved = self.saved.clone();
        gpui_view::transcript(
            &self.state,
            true,
            Rc::new(|_: Intent| {}),
            Rc::new(move |revision, session, message, digest| {
                saved
                    .borrow_mut()
                    .push((revision, session, message, digest))
            }),
            None,
        )
    }
}

#[gpui::test]
fn transcript_text_can_be_selected_and_copied(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "test".into(),
        pid: 1,
    };
    state.chat.transcript = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: vec![ui::Message {
            id: "msg_example".into(),
            created: 1,
            author: "Assistant".into(),
            text: "First line\nSecond line é".into(),
            from_user: false,
            parts: vec![],
        }],
    });
    {
        let (_, cx) = cx.add_window_view(move |_, _| Transcript {
            state,
            saved: Rc::default(),
        });
        cx.simulate_click(point(px(8.), px(36.)), Default::default());
        cx.simulate_keystrokes("cmd-a cmd-c");
    }
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("First line\nSecond line é")
    );
}

#[gpui::test]
fn saving_a_transcript_attachment_preserves_its_owner_and_digest(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "test".into(),
        pid: 1,
    };
    state.chat.session = Some(ui::SessionRow {
        id: "ses_example".into(),
        title: "Session".into(),
        directory: None,
        parent_id: None,
        activity: 0,
        archived: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    state.chat.transcript = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: vec![ui::Message {
            id: "msg_example".into(),
            created: 1,
            author: "You".into(),
            text: "text".into(),
            from_user: true,
            parts: vec![ui::MessagePart::Attachment {
                name: "file.txt".into(),
                mime: "text/plain".into(),
                digest: "digest".into(),
                bytes: 12,
            }],
        }],
    });
    let saved = Rc::new(RefCell::new(Vec::new()));
    let output = saved.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Transcript {
        state,
        saved: output,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(
        &*saved.borrow(),
        &[(
            4,
            "ses_example".into(),
            "msg_example".into(),
            "digest".into()
        )]
    );
}
