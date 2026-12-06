#![cfg(target_os = "macos")]
use gpui::{Context, TestAppContext, Window, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    ui::{self, Intent},
};

struct Banner {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
}
impl Render for Banner {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        gpui_view::connection_banner(
            &self.state,
            Rc::new(move |intent| actions.borrow_mut().push(intent)),
        )
    }
}

#[gpui::test]
fn failed_connection_offers_keyboard_retry_and_settings(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Failed("Disconnected".into());
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Banner {
        state,
        actions: output,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert!(matches!(
        &actions.borrow()[..],
        [Intent::RetryConnection, Intent::Show(ui::Page::Settings)]
    ));
}
