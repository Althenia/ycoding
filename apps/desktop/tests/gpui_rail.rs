#![cfg(target_os = "macos")]

use gpui::{Context, TestAppContext, Window, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view::{self, RailFilter},
    ui::{self, Intent},
};

struct Rail {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
    filters: Rc<RefCell<Vec<RailFilter>>>,
}

impl Render for Rail {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        let filters = self.filters.clone();
        gpui_view::session_rail(
            &self.state,
            false,
            RailFilter::All,
            Rc::new(move |intent| actions.borrow_mut().push(intent)),
            Rc::new(move |filter| filters.borrow_mut().push(filter)),
            ycoding_desktop::presentation::shell_palette("dark", true),
        )
    }
}

#[gpui::test]
fn rail_keyboard_selects_the_exact_session_and_filter(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 9,
        version: "test".into(),
        pid: 1,
    };
    state.sessions = ui::Read::Ready(ui::AtRevision {
        revision: 9,
        value: ui::SessionPage {
            items: vec![ui::SessionRow {
                id: "ses_12345678-1234-4abc-8def-123456789abc".into(),
                title: "A Session".into(),
                directory: None,
                parent_id: None,
                activity: 0,
                archived: false,
                pinned: false,
                ordinary: true,
                status_known: true,
                running: false,
                waiting: false,
            }],
            next: None,
        },
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let filters = Rc::new(RefCell::new(Vec::new()));
    let (output, selected) = (actions.clone(), filters.clone());
    let (_, cx) = cx.add_window_view(move |_, _| Rail {
        state,
        actions: output,
        filters: selected,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert_eq!(&*filters.borrow(), &[RailFilter::All]);
    for _ in 0..4 {
        cx.update(|window, cx| window.focus_next(cx));
    }
    cx.simulate_keystrokes("enter");
    assert!(
        matches!(&actions.borrow()[..], [Intent::SelectSession { revision: 9, session_id }] if session_id == "ses_12345678-1234-4abc-8def-123456789abc")
    );
}
