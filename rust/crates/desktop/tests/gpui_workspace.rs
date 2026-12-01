#![cfg(target_os = "macos")]
use gpui::{Context, TestAppContext, Window, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    ui::{self, Intent},
};

struct Workspace {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
}
impl Render for Workspace {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        gpui_view::workspace_rows(
            &self.state,
            Rc::new(move |intent| actions.borrow_mut().push(intent)),
        )
    }
}

#[gpui::test]
fn workspace_opens_only_a_row_from_the_active_revision(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 5,
        version: "test".into(),
        pid: 1,
    };
    state.workspace = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: vec![ui::DisplayRow {
            title: "Child".into(),
            details: ui::DisplayValue::Text("Ready".into()),
            session_id: Some("ses_example".into()),
        }],
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert!(
        matches!(&actions.borrow()[..], [Intent::SelectSession { revision: 5, session_id }] if session_id == "ses_example")
    );
}

#[gpui::test]
fn stale_workspace_rows_do_not_offer_actions(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 6,
        version: "test".into(),
        pid: 1,
    };
    state.workspace = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: vec![ui::DisplayRow {
            title: "Old child".into(),
            details: ui::DisplayValue::Empty,
            session_id: Some("ses_example".into()),
        }],
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert!(actions.borrow().is_empty());
}
