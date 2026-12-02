#![cfg(target_os = "macos")]
use gpui::{Context, TestAppContext, Window, prelude::*, px};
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
    for _ in 0..3 {
        cx.update(|window, cx| window.focus_next(cx));
    }
    cx.simulate_keystrokes("enter");
    assert!(matches!(
        &actions.borrow()[..],
        [Intent::Show(ui::Page::Projects)]
    ));
}

#[gpui::test]
fn activity_bar_tabs_visit_the_six_destinations_in_order(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Navigation {
        state: ui::State::default(),
        actions: output,
    });
    for _ in 0..6 {
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
    }
    assert!(matches!(
        &actions.borrow()[..],
        [
            Intent::Show(ui::Page::Chat),
            Intent::Show(ui::Page::Team),
            Intent::Show(ui::Page::Projects),
            Intent::Show(ui::Page::Workspaces),
            Intent::Show(ui::Page::Usage),
            Intent::Show(ui::Page::Settings)
        ]
    ));
}

#[gpui::test]
fn activity_destinations_keep_the_reference_hit_area(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let (_, cx) = cx.add_window_view(move |_, _| Navigation {
        state: ui::State::default(),
        actions,
    });
    for selector in ["activity-destination-Chat", "activity-destination-Settings"] {
        let bounds = cx.debug_bounds(selector).expect("visible destination");
        assert_eq!(bounds.size.width, px(72.));
        assert!(bounds.size.height >= px(56.));
    }
}
