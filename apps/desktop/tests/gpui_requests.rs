#![cfg(target_os = "macos")]
use gpui::{Context, TestAppContext, Window, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view::{self, RequestKey},
    ui,
};

struct Requests {
    state: ui::State,
    opened: Rc<RefCell<Vec<RequestKey>>>,
}
impl Render for Requests {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let opened = self.opened.clone();
        gpui_view::requests(
            &self.state,
            Rc::new(move |key| opened.borrow_mut().push(key)),
        )
    }
}

#[gpui::test]
fn live_requests_exclude_deferred_reviews(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 5,
        version: "test".into(),
        pid: 1,
    };
    state.chat.requests = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: vec![
            ui::PendingRequest {
                id: "review".into(),
                owner_session_id: "ses_child".into(),
                title: "Deferred".into(),
                details: ui::DisplayValue::Text("Review".into()),
                kind: ui::RequestKind::Review(ui::ReviewKind::Recovery),
                created: None,
            },
            ui::PendingRequest {
                id: "live".into(),
                owner_session_id: "ses_child".into(),
                title: "Permission".into(),
                details: ui::DisplayValue::Text("Read".into()),
                kind: ui::RequestKind::Permission {
                    allow_always: false,
                },
                created: None,
            },
        ],
    });
    let opened = Rc::new(RefCell::new(Vec::new()));
    let output = opened.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Requests {
        state,
        opened: output,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(opened.borrow()[0].id, "live");
}

#[gpui::test]
fn request_selection_preserves_its_owner_and_revision(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 5,
        version: "test".into(),
        pid: 1,
    };
    state.chat.requests = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: vec![ui::PendingRequest {
            id: "req_example".into(),
            owner_session_id: "ses_child".into(),
            title: "Permission".into(),
            details: ui::DisplayValue::Text("Read".into()),
            kind: ui::RequestKind::Permission {
                allow_always: false,
            },
            created: None,
        }],
    });
    let opened = Rc::new(RefCell::new(Vec::new()));
    let output = opened.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Requests {
        state,
        opened: output,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(
        &*opened.borrow(),
        &[RequestKey {
            revision: 5,
            owner_session_id: "ses_child".into(),
            id: "req_example".into()
        }]
    );
}

#[gpui::test]
fn waiting_child_answer_opens_the_exact_request_with_keyboard(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 7,
        version: "test".into(),
        pid: 1,
    };
    state.chat.requests = ui::Read::Ready(ui::AtRevision {
        revision: 7,
        value: vec![ui::PendingRequest {
            id: "qst_exact".into(),
            owner_session_id: "ses_child".into(),
            title: "general".into(),
            details: ui::DisplayValue::Text("Which option?".into()),
            kind: ui::RequestKind::ChildQuestion {
                parent_id: "ses_parent".into(),
            },
            created: None,
        }],
    });
    let opened = Rc::new(RefCell::new(Vec::new()));
    let output = opened.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Requests {
        state,
        opened: output,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(
        &*opened.borrow(),
        &[RequestKey {
            revision: 7,
            owner_session_id: "ses_child".into(),
            id: "qst_exact".into(),
        }]
    );
}
