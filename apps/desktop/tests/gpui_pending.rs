#![cfg(target_os = "macos")]

use std::{cell::RefCell, rc::Rc};

use gpui::{Context, TestAppContext, Window, prelude::*};
use ycoding_desktop::{
    gpui_view,
    ui::{self, Intent},
};

struct Tray {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
    interaction: gpui_view::TranscriptUi,
}

impl Render for Tray {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        gpui_view::pending_inputs(
            &self.state,
            ycoding_desktop::presentation::shell_palette("dark", true),
            Rc::new(move |intent| actions.borrow_mut().push(intent)),
            &self.interaction,
        )
    }
}

#[gpui::test]
fn pending_actions_are_keyboard_accessible(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 7,
        version: "test".into(),
        pid: 1,
    };
    state.chat.session = Some(ui::SessionRow {
        id: "ses_12345678-1234-4abc-8def-123456789abc".into(),
        title: "Test".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 0,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: true,
        waiting: false,
    });
    state.chat.pending_inputs = ui::Read::Ready(ui::AtRevision {
        revision: 7,
        value: vec![
            ui::PendingInput {
                edit_revision: None,
                id: "msg_12345678-1234-4abc-8def-123456789abc".into(),
                text: "Queued text".into(),
                delivery: ui::PendingDelivery::Queue,
            },
            ui::PendingInput {
                edit_revision: None,
                id: "msg_second".into(),
                text: "A long pending message\n".repeat(120),
                delivery: ui::PendingDelivery::Steer,
            },
        ],
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let captured = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Tray {
        state,
        actions: captured,
        interaction: Default::default(),
    });
    let remove = cx
        .debug_bounds("Remove-msg_12345678-1234-4abc-8def-123456789abc")
        .unwrap();
    let steer = cx
        .debug_bounds("Steer-msg_12345678-1234-4abc-8def-123456789abc")
        .unwrap();
    assert_eq!(remove.top(), steer.top());
    assert!(remove.right() <= steer.left());
    assert!(cx.debug_bounds("Steer-msg_second").is_none());
    assert!(cx.debug_bounds("Remove-msg_second").unwrap().bottom() <= remove.top() + gpui::px(84.));
    cx.simulate_click(steer.center(), Default::default());
    assert!(
        matches!(actions.take().as_slice(), [Intent::ChangePendingInput { revision: 7, action: ui::PendingInputAction::Steer, message_id, .. }] if message_id == "msg_12345678-1234-4abc-8def-123456789abc")
    );
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert!(matches!(
        &actions.borrow()[..],
        [Intent::ChangePendingInput {
            revision: 7,
            action: ui::PendingInputAction::Remove,
            ..
        }]
    ));
}
