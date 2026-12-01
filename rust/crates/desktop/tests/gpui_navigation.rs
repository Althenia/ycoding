#![cfg(target_os = "macos")]
use gpui::{Context, TestAppContext, Window, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    ui::{self, Intent},
};

struct Navigation {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
}
impl Render for Navigation {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        gpui_view::navigation(
            &self.state,
            Rc::new(move |intent| actions.borrow_mut().push(intent)),
        )
    }
}

#[gpui::test]
fn keyboard_navigation_reaches_the_requested_page(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Navigation {
        state: ui::State::default(),
        actions: output,
    });
    for _ in 0..4 {
        cx.update(|window, cx| window.focus_next(cx));
    }
    cx.simulate_keystrokes("enter");
    assert!(matches!(
        &actions.borrow()[..],
        [Intent::Show(ui::Page::Projects)]
    ));
}
